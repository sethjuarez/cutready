//! Unit tests for the Prompty executor model port.

use std::pin::Pin;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Mutex,
};
use std::task::{Context, Poll};

use futures_util::Stream;
use httpmock::prelude::*;
use prompty::interfaces::InvokerError;
use prompty::types::ToolCall;
use prompty::{
    ContextPortability, DelegatedStateReference, ModelInvocationContextSnapshot,
    NoopModelStreamPort,
};

use super::*;

struct DropObservedStream {
    chunks: std::collections::VecDeque<Value>,
    dropped: Arc<AtomicBool>,
    pending_after_chunks: bool,
}

impl Stream for DropObservedStream {
    type Item = Value;

    fn poll_next(mut self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        if let Some(chunk) = self.chunks.pop_front() {
            Poll::Ready(Some(chunk))
        } else if self.pending_after_chunks {
            Poll::Pending
        } else {
            Poll::Ready(None)
        }
    }
}

impl Drop for DropObservedStream {
    fn drop(&mut self) {
        self.dropped.store(true, Ordering::SeqCst);
    }
}

struct ScriptedExecutor {
    chunks: Mutex<Option<Vec<Value>>>,
    dropped: Arc<AtomicBool>,
    pending_after_chunks: bool,
}

#[async_trait]
impl Executor for ScriptedExecutor {
    async fn execute(
        &self,
        _agent: &Prompty,
        _messages: &[Message],
    ) -> Result<Value, InvokerError> {
        Err(InvokerError::Execute("streaming required".into()))
    }

    async fn execute_stream(
        &self,
        _agent: &Prompty,
        _messages: &[Message],
    ) -> Result<Pin<Box<dyn Stream<Item = Value> + Send>>, InvokerError> {
        Ok(Box::pin(DropObservedStream {
            chunks: self
                .chunks
                .lock()
                .unwrap()
                .take()
                .unwrap_or_default()
                .into(),
            dropped: self.dropped.clone(),
            pending_after_chunks: self.pending_after_chunks,
        }))
    }
}

struct ScriptedProcessor;

#[async_trait]
impl Processor for ScriptedProcessor {
    async fn process(&self, _agent: &Prompty, response: Value) -> Result<Value, InvokerError> {
        Ok(response)
    }

    fn process_stream(
        &self,
        inner: Pin<Box<dyn Stream<Item = Value> + Send>>,
    ) -> Result<Pin<Box<dyn Stream<Item = StreamChunk> + Send>>, InvokerError> {
        Ok(Box::pin(inner.filter_map(|chunk| async move {
            match chunk.get("kind").and_then(Value::as_str) {
                Some("text") => Some(StreamChunk::Text(
                    chunk["value"].as_str().unwrap_or_default().to_string(),
                )),
                Some("thinking") => Some(StreamChunk::Thinking(
                    chunk["value"].as_str().unwrap_or_default().to_string(),
                )),
                Some("tool") => Some(StreamChunk::Tool(ToolCall {
                    id: chunk["id"].as_str().unwrap_or_default().to_string(),
                    name: chunk["name"].as_str().unwrap_or_default().to_string(),
                    arguments: chunk["arguments"].as_str().unwrap_or_default().to_string(),
                })),
                Some("usage") => Some(StreamChunk::Usage(Usage {
                    input_tokens: chunk["input_tokens"].as_u64().unwrap_or_default(),
                    output_tokens: chunk["output_tokens"].as_u64().unwrap_or_default(),
                    total_tokens: chunk["total_tokens"].as_u64().unwrap_or_default(),
                })),
                Some("failure") => Some(StreamChunk::Failure(
                    if chunk["outcome_unknown"].as_bool().unwrap_or(false) {
                        StreamFailure::Indeterminate(
                            chunk["message"].as_str().unwrap_or_default().to_string(),
                        )
                    } else {
                        StreamFailure::Determinate(
                            chunk["message"].as_str().unwrap_or_default().to_string(),
                        )
                    },
                )),
                _ => None,
            }
        })))
    }
}

#[derive(Default)]
struct RecordingStreamPort {
    chunks: Mutex<Vec<ModelStreamChunk>>,
}

#[async_trait]
impl ModelStreamPort for RecordingStreamPort {
    async fn emit(&self, chunk: ModelStreamChunk) {
        self.chunks.lock().unwrap().push(chunk);
    }
}

fn request() -> ModelInvocationRequest {
    ModelInvocationRequest {
        context: ModelInvocationContextSnapshot {
            id: "context-1".into(),
            session_id: "session-1".into(),
            turn_id: "turn-1".into(),
            invocation_id: "invocation-1".into(),
            iteration: 0,
            messages: vec![Message::with_text(Role::User, "Inspect the project.")],
            decisions: Some(Vec::new()),
            stable_prefix_messages: 0,
            context_state: InvocationContextState {
                portability: ContextPortability::Portable,
                delegated_state: Some(Vec::new()),
            },
            metadata: Value::Null,
        },
    }
}

fn responses_sse(id: &str, text: &str) -> String {
    format!(
        "data: {}\n\ndata: {}\n\ndata: [DONE]\n\n",
        json!({
            "type": "response.output_text.delta",
            "delta": text,
        }),
        json!({
            "type": "response.completed",
            "response": {
                "object": "response",
                "id": id,
                "output": [],
                "output_text": text,
                "usage": {
                    "input_tokens": 3,
                    "output_tokens": 2,
                    "total_tokens": 5,
                },
            },
        }),
    )
}

fn responses_tool_sse(id: &str) -> String {
    format!(
        "data: {}\n\ndata: [DONE]\n\n",
        json!({
            "type": "response.completed",
            "response": {
                "object": "response",
                "id": id,
                "output": [{
                    "type": "function_call",
                    "call_id": "call-list",
                    "name": "list_project_files",
                    "arguments": "{}",
                }],
                "output_text": "",
                "usage": {
                    "input_tokens": 3,
                    "output_tokens": 2,
                    "total_tokens": 5,
                },
            },
        }),
    )
}

fn responses_continuation_request(prefix_changed: bool) -> ModelInvocationRequest {
    let boundary_prefix = vec![
        Message::with_text(Role::System, "Stable instructions"),
        Message::with_text(Role::User, "Inspect the project"),
    ];
    let mut messages = boundary_prefix.clone();
    if prefix_changed {
        messages[0] = Message::with_text(Role::System, "Changed instructions");
    }
    let mut function_call = Message::with_text(Role::Assistant, "");
    function_call.metadata = json!({
        "responses_function_call": {
            "type": "function_call",
            "call_id": "call-list",
            "name": "list_project_files",
            "arguments": "{}",
        },
    });
    messages.push(function_call);
    messages.push(Message::tool_result("call-list", "planning-notes.md"));
    ModelInvocationRequest {
        context: ModelInvocationContextSnapshot {
            id: "context-continuation".into(),
            session_id: "session-continuation".into(),
            turn_id: "turn-continuation".into(),
            invocation_id: "invocation-continuation".into(),
            iteration: 1,
            messages,
            decisions: Some(Vec::new()),
            stable_prefix_messages: 2,
            context_state: InvocationContextState {
                portability: ContextPortability::Delegated,
                delegated_state: Some(vec![DelegatedStateReference {
                    provider: "openai".into(),
                    kind: "response".into(),
                    id: "resp-prior".into(),
                    metadata: json!({
                        "prompty.openai.responses.boundary": {
                            "inputMessages": boundary_prefix,
                        },
                    }),
                }]),
            },
            metadata: Value::Null,
        },
    }
}

#[tokio::test]
async fn streams_text_and_preserves_tool_identity_and_arguments_without_agentive() {
    let dropped = Arc::new(AtomicBool::new(false));
    let port = PromptyExecutorModelPort::new(
        Prompty::default(),
        Arc::new(ScriptedExecutor {
            chunks: Mutex::new(Some(vec![
                json!({"kind": "text", "value": "Inspecting "}),
                json!({"kind": "text", "value": "now."}),
                json!({
                    "kind": "tool",
                    "id": "call-list",
                    "name": "list_project_files",
                    "arguments": "{\"include_images\":false}"
                }),
            ])),
            dropped: dropped.clone(),
            pending_after_chunks: false,
        }),
        Arc::new(ScriptedProcessor),
    );
    let stream = RecordingStreamPort::default();

    let response = port
        .invoke(&request(), &CancellationToken::new(), &stream)
        .await
        .unwrap();

    assert!(dropped.load(Ordering::SeqCst));
    let chunks = stream.chunks.lock().unwrap();
    assert!(matches!(
        chunks.as_slice(),
        [
            ModelStreamChunk::Text(first),
            ModelStreamChunk::Text(second),
            ModelStreamChunk::Provider(_)
        ] if first == "Inspecting " && second == "now."
    ));
    assert_eq!(
        response.assistant_messages.as_deref().unwrap_or(&[])[0].text_content(),
        "Inspecting now."
    );
    let tool_requests = response.tool_requests.as_deref().unwrap_or(&[]);
    assert_eq!(tool_requests.len(), 1);
    assert_eq!(tool_requests[0].id, "call-list");
    assert_eq!(tool_requests[0].name, "list_project_files");
    assert_eq!(
        tool_requests[0].metadata["arguments_json"],
        "{\"include_images\":false}"
    );
    let native_calls = serde_json::from_value::<Vec<harness_contract::execution::ToolCall>>(
        response.assistant_messages.as_deref().unwrap_or(&[])[0].metadata["tool_calls"].clone(),
    )
    .unwrap();
    assert_eq!(native_calls[0].id, "call-list");
    assert_eq!(native_calls[0].function.name, "list_project_files");
    assert_eq!(
        native_calls[0].function.arguments,
        "{\"include_images\":false}"
    );
    assert_eq!(response.metadata, Value::Null);
}

#[tokio::test]
async fn tool_only_assistant_message_has_null_native_content_shape() {
    let port = PromptyExecutorModelPort::new(
        Prompty::default(),
        Arc::new(ScriptedExecutor {
            chunks: Mutex::new(Some(vec![json!({
                "kind": "tool",
                "id": "call-list",
                "name": "list_project_files",
                "arguments": "{}"
            })])),
            dropped: Arc::new(AtomicBool::new(false)),
            pending_after_chunks: false,
        }),
        Arc::new(ScriptedProcessor),
    );

    let response = port
        .invoke(&request(), &CancellationToken::new(), &NoopModelStreamPort)
        .await
        .unwrap();
    assert!(response.assistant_messages.as_deref().unwrap_or(&[])[0]
        .parts
        .is_empty());
}

#[tokio::test]
async fn projects_terminal_usage_metadata() {
    let port = PromptyExecutorModelPort::new(
        Prompty::default(),
        Arc::new(ScriptedExecutor {
            chunks: Mutex::new(Some(vec![json!({
                "kind": "usage",
                "input_tokens": 11,
                "output_tokens": 4,
                "total_tokens": 15
            })])),
            dropped: Arc::new(AtomicBool::new(false)),
            pending_after_chunks: false,
        }),
        Arc::new(ScriptedProcessor),
    );

    let response = port
        .invoke(&request(), &CancellationToken::new(), &NoopModelStreamPort)
        .await
        .unwrap();

    assert_eq!(
        response
            .usage
            .as_ref()
            .expect("typed terminal usage should be present")
            .total_tokens,
        15
    );
    assert_eq!(response.metadata, Value::Null);
}

#[tokio::test]
async fn prompty_stream_preserves_token_thinking_order_and_typed_usage() {
    let port = PromptyExecutorModelPort::new(
        Prompty::default(),
        Arc::new(ScriptedExecutor {
            chunks: Mutex::new(Some(vec![
                json!({"kind": "text", "value": "first"}),
                json!({"kind": "thinking", "value": "reasoning"}),
                json!({"kind": "text", "value": "second"}),
                json!({
                    "kind": "usage",
                    "input_tokens": 8,
                    "output_tokens": 3,
                    "total_tokens": 11,
                }),
            ])),
            dropped: Arc::new(AtomicBool::new(false)),
            pending_after_chunks: false,
        }),
        Arc::new(ScriptedProcessor),
    );
    let stream = RecordingStreamPort::default();

    let response = port
        .invoke(&request(), &CancellationToken::new(), &stream)
        .await
        .unwrap();

    assert_eq!(
        stream.chunks.lock().unwrap().as_slice(),
        &[
            ModelStreamChunk::Text("first".into()),
            ModelStreamChunk::Thinking("reasoning".into()),
            ModelStreamChunk::Text("second".into()),
        ]
    );
    assert_eq!(response.output, Some(Value::String("firstsecond".into())));
    assert_eq!(response.usage.unwrap().total_tokens, 11);
}

#[tokio::test]
async fn prompty_cancellation_before_provider_invocation_opens_no_stream() {
    let dropped = Arc::new(AtomicBool::new(false));
    let port = PromptyExecutorModelPort::new(
        Prompty::default(),
        Arc::new(ScriptedExecutor {
            chunks: Mutex::new(Some(vec![json!({"kind": "text", "value": "unused"})])),
            dropped: dropped.clone(),
            pending_after_chunks: false,
        }),
        Arc::new(ScriptedProcessor),
    );
    let cancellation = CancellationToken::new();
    cancellation.cancel();

    let error = port
        .invoke(&request(), &cancellation, &NoopModelStreamPort)
        .await
        .unwrap_err();

    assert!(error.to_string().contains("cancelled"));
    assert!(!dropped.load(Ordering::SeqCst));
}

#[tokio::test]
async fn prompty_openai_responses_continuation_sends_only_verified_delta() {
    let server = MockServer::start();
    let expected = json!({
        "model": "gpt-5.1-codex",
        "input": [{
            "type": "function_call_output",
            "call_id": "call-list",
            "output": "planning-notes.md",
        }],
        "previous_response_id": "resp-prior",
        "stream": true,
    });
    let provider = server.mock(|when, then| {
        when.method(POST).path("/v1/responses").json_body(expected);
        then.status(200)
            .header("content-type", "text/event-stream")
            .body(responses_sse("resp-next", "continued"));
    });
    let production = build_production_model(
        &LlmConfig {
            provider: LlmProvider::Openai,
            endpoint: server.url(""),
            api_key: "test-key".into(),
            model: "gpt-5.1-codex".into(),
            model_base_model: None,
            bearer_token: None,
            reasoning_effort: None,
            model_reasoning_efforts: None,
        },
        None,
        Vec::new(),
    )
    .unwrap();

    let response = production
        .port
        .invoke(
            &responses_continuation_request(false),
            &CancellationToken::new(),
            &NoopModelStreamPort,
        )
        .await
        .unwrap();

    provider.assert();
    assert_eq!(response.output, Some(Value::String("continued".into())));
    let next_state = response.next_context_state.as_ref().unwrap();
    assert_eq!(next_state.portability, ContextPortability::Delegated);
    assert_eq!(
        next_state.delegated_state.as_deref().unwrap_or(&[])[0].id,
        "resp-next"
    );
}

#[tokio::test]
async fn prompty_openai_responses_text_completion_keeps_final_assistant_message() {
    let with_payload_text = responses_sse("resp-text", "Final answer.");
    // Some providers stream the text but leave the completed payload's text empty.
    let streamed_only =
        with_payload_text.replace(r#""output_text":"Final answer.""#, r#""output_text":"""#);
    assert_ne!(streamed_only, with_payload_text);
    for body in [with_payload_text, streamed_only] {
        let server = MockServer::start();
        let provider = server.mock(|when, then| {
            when.method(POST).path("/v1/responses");
            then.status(200)
                .header("content-type", "text/event-stream")
                .body(body);
        });
        let production = build_production_model(
            &LlmConfig {
                provider: LlmProvider::Openai,
                endpoint: server.url(""),
                api_key: "test-key".into(),
                model: "gpt-5.1-codex".into(),
                model_base_model: None,
                bearer_token: None,
                reasoning_effort: None,
                model_reasoning_efforts: None,
            },
            None,
            Vec::new(),
        )
        .unwrap();

        let response = production
            .port
            .invoke(&request(), &CancellationToken::new(), &NoopModelStreamPort)
            .await
            .unwrap();

        provider.assert();
        assert_eq!(
            response.next_context_state.as_ref().unwrap().portability,
            ContextPortability::Delegated
        );
        assert_eq!(response.output, Some(Value::String("Final answer.".into())));
        let assistant_messages = response.assistant_messages.as_deref().unwrap_or(&[]);
        assert_eq!(assistant_messages.len(), 1);
        assert_eq!(assistant_messages[0].role, Role::Assistant);
        assert_eq!(assistant_messages[0].text_content(), "Final answer.");
    }
}

#[tokio::test]
async fn prompty_openai_responses_tool_call_keeps_portable_replay_pairing() {
    let server = MockServer::start();
    let provider = server.mock(|when, then| {
        when.method(POST).path("/v1/responses").json_body(json!({
            "model": "gpt-5.1-codex",
            "input": [{"role": "user", "content": "Inspect the project"}],
            "stream": true,
        }));
        then.status(200)
            .header("content-type", "text/event-stream")
            .body(responses_tool_sse("resp-tool"));
    });
    let production = build_production_model(
        &LlmConfig {
            provider: LlmProvider::Openai,
            endpoint: server.url(""),
            api_key: "test-key".into(),
            model: "gpt-5.1-codex".into(),
            model_base_model: None,
            bearer_token: None,
            reasoning_effort: None,
            model_reasoning_efforts: None,
        },
        None,
        Vec::new(),
    )
    .unwrap();
    let mut initial = request();
    initial.context.messages = vec![Message::with_text(Role::User, "Inspect the project")];

    let response = production
        .port
        .invoke(&initial, &CancellationToken::new(), &NoopModelStreamPort)
        .await
        .unwrap();

    provider.assert();
    let next_state = response.next_context_state.as_ref().unwrap();
    assert_eq!(next_state.portability, ContextPortability::Delegated);
    assert_eq!(
        next_state.delegated_state.as_deref().unwrap_or(&[])[0].id,
        "resp-tool"
    );
    assert_eq!(
        response.tool_requests.as_deref().unwrap_or(&[])[0].id,
        "call-list"
    );
    assert_eq!(
        response.assistant_messages.as_deref().unwrap_or(&[])[0].metadata
            ["responses_function_call"]["call_id"],
        "call-list"
    );
    assert_eq!(
        response.assistant_messages.as_deref().unwrap_or(&[])[0].metadata["tool_calls"][0]["id"],
        "call-list"
    );
}

#[tokio::test]
async fn prompty_openai_responses_prefix_change_replays_complete_portable_exchange() {
    let server = MockServer::start();
    let expected = json!({
        "model": "gpt-5.1-codex",
        "instructions": "Changed instructions",
        "input": [
            {"role": "user", "content": "Inspect the project"},
            {
                "type": "function_call",
                "call_id": "call-list",
                "name": "list_project_files",
                "arguments": "{}",
            },
            {
                "type": "function_call_output",
                "call_id": "call-list",
                "output": "planning-notes.md",
            },
        ],
        "stream": true,
    });
    let provider = server.mock(|when, then| {
        when.method(POST).path("/v1/responses").json_body(expected);
        then.status(200)
            .header("content-type", "text/event-stream")
            .body(responses_sse("resp-replayed", "portable"));
    });
    let production = build_production_model(
        &LlmConfig {
            provider: LlmProvider::Openai,
            endpoint: server.url(""),
            api_key: "test-key".into(),
            model: "gpt-5.1-codex".into(),
            model_base_model: None,
            bearer_token: None,
            reasoning_effort: None,
            model_reasoning_efforts: None,
        },
        None,
        Vec::new(),
    )
    .unwrap();

    let response = production
        .port
        .invoke(
            &responses_continuation_request(true),
            &CancellationToken::new(),
            &NoopModelStreamPort,
        )
        .await
        .unwrap();

    provider.assert();
    assert_eq!(response.output, Some(Value::String("portable".into())));
}

#[tokio::test]
async fn cancellation_terminates_consumption_and_drops_underlying_stream() {
    let dropped = Arc::new(AtomicBool::new(false));
    let port = Arc::new(PromptyExecutorModelPort::new(
        Prompty::default(),
        Arc::new(ScriptedExecutor {
            chunks: Mutex::new(Some(Vec::new())),
            dropped: dropped.clone(),
            pending_after_chunks: true,
        }),
        Arc::new(ScriptedProcessor),
    ));
    let cancellation = CancellationToken::new();
    let cancellation_for_task = cancellation.clone();
    let task = tokio::spawn(async move {
        port.invoke(&request(), &cancellation_for_task, &NoopModelStreamPort)
            .await
    });
    tokio::task::yield_now().await;
    cancellation.cancel();

    let error = tokio::time::timeout(std::time::Duration::from_secs(1), task)
        .await
        .expect("model port should stop consuming after cancellation")
        .unwrap()
        .unwrap_err();
    assert!(error.to_string().contains("cancelled"));
    assert!(dropped.load(Ordering::SeqCst));
}

#[tokio::test]
async fn classified_stream_failure_preserves_reconciliation_semantics() {
    for (outcome_unknown, expected_unknown) in [(false, false), (true, true)] {
        let port = PromptyExecutorModelPort::new(
            Prompty::default(),
            Arc::new(ScriptedExecutor {
                chunks: Mutex::new(Some(vec![json!({
                    "kind": "failure",
                    "message": "stream ended after dispatch",
                    "outcome_unknown": outcome_unknown,
                })])),
                dropped: Arc::new(AtomicBool::new(false)),
                pending_after_chunks: false,
            }),
            Arc::new(ScriptedProcessor),
        );

        let error = port
            .invoke(&request(), &CancellationToken::new(), &NoopModelStreamPort)
            .await
            .unwrap_err();

        assert_eq!(error.outcome_unknown, expected_unknown);
        assert_eq!(error.message, "stream ended after dispatch");
    }
}

#[test]
fn converts_cutready_json_schema_to_prompty_function_properties() {
    let tool = ToolDefinition::function(
        "inspect",
        "Inspect a nested target.",
        json!({
            "type": "object",
            "properties": {
                "target": {
                    "type": "object",
                    "properties": {
                        "kind": {
                            "type": "string",
                            "enum": ["sketch", "storyboard"]
                        },
                        "paths": {
                            "type": "array",
                            "items": { "type": "string" }
                        }
                    },
                    "required": ["kind"]
                }
            },
            "required": ["target"]
        }),
    );

    let value = tool_definition_to_prompty_value(&tool).unwrap();

    assert_eq!(value["kind"], "function");
    assert_eq!(value["parameters"][0]["name"], "target");
    assert_eq!(value["parameters"][0]["kind"], "object");
    assert_eq!(value["parameters"][0]["required"], true);
    assert_eq!(
        value["parameters"][0]["properties"][0]["enumValues"],
        json!(["sketch", "storyboard"])
    );
    assert_eq!(
        value["parameters"][0]["properties"][1]["items"]["kind"],
        "string"
    );
}

#[test]
fn production_factory_selects_openai_responses_without_agentive_transport() {
    let config = LlmConfig {
        provider: LlmProvider::Openai,
        endpoint: String::new(),
        api_key: "test-key".into(),
        model: "gpt-5.1-codex".into(),
        model_base_model: None,
        bearer_token: None,
        reasoning_effort: None,
        model_reasoning_efforts: None,
    };

    let tool = ToolDefinition::function(
        "inspect",
        "Inspect the project.",
        json!({
            "type": "object",
            "properties": {
                "target": { "type": "string" }
            },
            "required": ["target"]
        }),
    );

    let production = build_production_model(&config, Some(10_000), vec![tool]).unwrap();

    assert_eq!(production.provider_name, "openai");
    assert_eq!(production.model_name, "gpt-5.1-codex");
    assert_eq!(production.context_budget_chars, 30_000);
    assert_eq!(
        production.port.agent.model["provider"].as_str(),
        Some("openai")
    );
    assert_eq!(production.port.agent.model["id"], "gpt-5.1-codex");
}

#[test]
fn invoker_error_to_port_fails_fast_only_on_deterministic_http_errors() {
    for (status, retryable) in [
        (400, false),
        (404, false),
        (408, true),
        (429, true),
        (503, true),
    ] {
        let port = invoker_error_to_port(InvokerError::http_status_error(status, "boom"));
        assert_eq!(port.retryable, retryable, "HTTP {status}");
    }
    assert!(invoker_error_to_port(InvokerError::Execute("connection reset".into())).retryable);
}

#[test]
fn production_factory_maps_reasoning_effort_to_prompty_options() {
    let config = LlmConfig {
        provider: LlmProvider::Openai,
        endpoint: String::new(),
        api_key: "test-key".into(),
        model: "gpt-5.1-codex".into(),
        model_base_model: None,
        bearer_token: None,
        reasoning_effort: Some("high".into()),
        model_reasoning_efforts: None,
    };

    let production = build_production_model(&config, Some(10_000), Vec::new()).unwrap();

    assert_eq!(
        production.port.agent.model["options"]["reasoningEffort"],
        "high"
    );
}

#[test]
fn production_factory_routes_deployment_alias_by_base_model() {
    let config = LlmConfig {
        provider: LlmProvider::Openai,
        endpoint: String::new(),
        api_key: "test-key".into(),
        model: "demo-deployment".into(),
        model_base_model: Some("gpt-6-astra".into()),
        bearer_token: None,
        reasoning_effort: Some("high".into()),
        model_reasoning_efforts: Some("low,medium,high,xhigh,max".into()),
    };

    let production = build_production_model(&config, Some(10_000), Vec::new()).unwrap();

    assert_eq!(production.model_name, "demo-deployment");
    assert_eq!(production.port.agent.model["apiType"], "responses");
    assert_eq!(
        production.port.agent.model["options"]["reasoningEffort"],
        "high"
    );
}

#[test]
fn production_factory_omits_chat_reasoning_effort() {
    let config = LlmConfig {
        provider: LlmProvider::Openai,
        endpoint: String::new(),
        api_key: "test-key".into(),
        model: "gpt-5.6-luna".into(),
        model_base_model: None,
        bearer_token: None,
        reasoning_effort: Some("high".into()),
        model_reasoning_efforts: None,
    };

    let production = build_production_model(&config, Some(10_000), Vec::new()).unwrap();

    assert_eq!(production.port.agent.model["apiType"], "chat");
    assert!(production.port.agent.model["options"]
        .get("reasoningEffort")
        .is_none());
}

#[test]
fn production_factory_omits_chat_reasoning_effort_from_openai_wire_args() {
    let config = LlmConfig {
        provider: LlmProvider::Openai,
        endpoint: String::new(),
        api_key: "test-key".into(),
        model: "gpt-5.6-luna".into(),
        model_base_model: None,
        bearer_token: None,
        reasoning_effort: Some("high".into()),
        model_reasoning_efforts: None,
    };
    let tool = ToolDefinition::function(
        "inspect",
        "Inspect the project.",
        json!({
            "type": "object",
            "properties": {
                "target": { "type": "string" }
            },
            "required": ["target"]
        }),
    );

    let production = build_production_model(&config, Some(10_000), vec![tool]).unwrap();
    let wire = prompty_openai::build_chat_args(&production.port.agent, &[]).unwrap();

    assert_eq!(wire["model"], "gpt-5.6-luna");
    assert!(wire.get("tools").is_some());
    assert!(wire.get("reasoning_effort").is_none());
}

#[test]
fn prompty_production_dependencies_remain_pinned_to_a_single_revision() {
    // Production Prompty crates are pinned to one immutable crates.io release.
    // Bump this constant whenever the pin moves.
    const VERSION: &str = "2.1.1";
    let manifest = include_str!("../Cargo.toml");
    let app_manifest = include_str!("../../../src-tauri/Cargo.toml");
    // The lockfile lives at the workspace root, three directories above
    // this crate source file (crates/harness-prompty/src/model.rs).
    let lockfile = include_str!("../../../Cargo.lock");

    assert_eq!(
        manifest
            .matches(&format!("version = \"={VERSION}\""))
            .count(),
        4,
        "all production Prompty crates must use the audited version"
    );
    assert_eq!(
        app_manifest
            .matches(&format!("version = \"={VERSION}\""))
            .count(),
        4,
        "all app Prompty crates must use the audited version"
    );
    assert!(lockfile.contains(VERSION));
}

#[test]
fn production_factory_requires_host_injected_foundry_token() {
    let config = LlmConfig {
        provider: LlmProvider::MicrosoftFoundry,
        endpoint: "https://example.services.ai.azure.com/api/projects/demo".into(),
        api_key: String::new(),
        model: "gpt-4o".into(),
        model_base_model: None,
        bearer_token: None,
        reasoning_effort: None,
        model_reasoning_efforts: None,
    };

    let error = build_production_model(&config, None, Vec::new())
        .err()
        .expect("Foundry must not silently fall back without a host token");

    assert!(error.contains("refreshed Entra bearer token"));
}

#[test]
fn azure_chat_completions_routes_bearer_auth_to_openai_v1_transport() {
    let config = LlmConfig {
        provider: LlmProvider::AzureOpenai,
        endpoint: "https://example.openai.azure.com".into(),
        api_key: "legacy-key".into(),
        model: "gpt-4o".into(),
        model_base_model: None,
        bearer_token: Some("entra-token".into()),
        reasoning_effort: None,
        model_reasoning_efforts: None,
    };

    let production = build_production_model(&config, None, Vec::new()).unwrap();
    assert_eq!(production.provider_name, "openai");
}
