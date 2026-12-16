use std::sync::Arc;

use async_trait::async_trait;
use futures_util::StreamExt;
use prompty::interfaces::{Executor, InvokerError, Processor};
use prompty::model::{context::LoadContext, Agent as Prompty};
use prompty::model::{
    InvocationContextPortability, InvocationContextState, InvocationUsage, ModelToolRequest,
};
use prompty::types::{Message, Role, StreamChunk};
#[cfg(test)]
use prompty::types::{StreamFailure, Usage};
use prompty::{
    CancellationToken, ModelInvocationContextSnapshot, ModelInvocationRequest,
    ModelInvocationResponse, ModelPort, ModelStreamChunk, ModelStreamPort, NoopModelStreamPort,
    PortError,
};
use serde_json::{json, Value};

use harness_contract::llm::{context_budget, LlmConfig, LlmProvider};
use harness_contract::routing::{
    resolve_agent_model_route, AgentRunRequirements, HistoryStrategy, ModelApiRoute,
};
use harness_contract::tools::ToolDefinition;

pub struct ProductionPromptyModel {
    pub port: Arc<PromptyExecutorModelPort>,
    pub provider_name: String,
    pub model_name: String,
    pub context_budget_chars: usize,
    pub history_strategy: HistoryStrategy,
}

pub fn build_production_model(
    config: &LlmConfig,
    reported_context_length: Option<usize>,
    tools: Vec<ToolDefinition>,
) -> Result<ProductionPromptyModel, String> {
    let model_name = effective_model(config).to_string();
    let base_model = config
        .model_base_model
        .as_deref()
        .map(str::trim)
        .filter(|model| !model.is_empty());
    let route = resolve_agent_model_route(
        config.provider.clone(),
        &model_name,
        "prompty",
        AgentRunRequirements {
            tool_calling: !tools.is_empty(),
            vision: false,
            reasoning_effort: config.reasoning_effort.clone(),
        },
        base_model,
        config.model_reasoning_efforts.as_deref(),
    )
    .map_err(|error| error.to_string())?;
    let responses = route.api_route == ModelApiRoute::Responses;
    let (provider_name, connection, executor, processor): (
        String,
        Value,
        Arc<dyn Executor>,
        Arc<dyn Processor>,
    ) = match config.provider {
        LlmProvider::Openai => (
            "openai".into(),
            json!({
                "kind": "key",
                "endpoint": effective_endpoint(config),
                "apiKey": config.api_key,
            }),
            Arc::new(prompty_openai::OpenAIExecutor),
            Arc::new(prompty_openai::OpenAIProcessor),
        ),
        LlmProvider::Anthropic => (
            "anthropic".into(),
            json!({
                "kind": "key",
                "endpoint": "https://api.anthropic.com",
                "apiKey": config.api_key,
            }),
            Arc::new(prompty_anthropic::AnthropicExecutor),
            Arc::new(prompty_anthropic::AnthropicProcessor),
        ),
        LlmProvider::MicrosoftFoundry if responses => {
            let token = required_bearer_token(config)?;
            (
                "openai".into(),
                json!({
                    "kind": "key",
                    "endpoint": foundry_openai_v1_endpoint(&config.endpoint)?,
                    "apiKey": token,
                }),
                Arc::new(prompty_openai::OpenAIExecutor),
                Arc::new(prompty_openai::OpenAIProcessor),
            )
        }
        LlmProvider::MicrosoftFoundry => {
            let token = required_bearer_token(config)?;
            (
                "foundry".into(),
                json!({
                    "kind": "foundry",
                    "endpoint": config.endpoint,
                    "apiKey": token,
                }),
                Arc::new(prompty_foundry::FoundryExecutor),
                Arc::new(prompty_foundry::FoundryProcessor),
            )
        }
        LlmProvider::AzureOpenai if responses && config.bearer_token.is_none() => {
            return Err(
                "Prompty Responses API with Azure OpenAI API-key auth is not supported; use Entra bearer authentication or a chat-completions model"
                    .into(),
            );
        }
        LlmProvider::AzureOpenai if responses => (
            "openai".into(),
            json!({
                "kind": "key",
                "endpoint": azure_openai_v1_endpoint(&config.endpoint)?,
                "apiKey": required_bearer_token(config)?,
            }),
            Arc::new(prompty_openai::OpenAIExecutor),
            Arc::new(prompty_openai::OpenAIProcessor),
        ),
        LlmProvider::AzureOpenai
            if config
                .bearer_token
                .as_deref()
                .is_some_and(|token| !token.is_empty()) =>
        {
            (
                "openai".into(),
                json!({
                    "kind": "key",
                    "endpoint": azure_openai_v1_endpoint(&config.endpoint)?,
                    "apiKey": required_bearer_token(config)?,
                }),
                Arc::new(prompty_openai::OpenAIExecutor),
                Arc::new(prompty_openai::OpenAIProcessor),
            )
        }
        LlmProvider::AzureOpenai => (
            "foundry".into(),
            json!({
                "kind": "key",
                "endpoint": config.endpoint,
                "apiKey": config.api_key,
            }),
            Arc::new(prompty_foundry::FoundryExecutor),
            Arc::new(prompty_foundry::FoundryProcessor),
        ),
    };
    let api_type = if responses { "responses" } else { "chat" };
    let tool_values = tools
        .iter()
        .map(tool_definition_to_prompty_value)
        .collect::<Result<Vec<_>, _>>()?;
    let mut options = json!({ "stream": true });
    if let Some(reasoning_effort) = route.effective_reasoning_effort.as_deref() {
        options["reasoningEffort"] = Value::String(reasoning_effort.to_string());
    }
    log::info!(
        "[prompty_model] provider={} model={} api_type={} tools={} reasoning_effort_option={:?}",
        provider_name,
        model_name,
        api_type,
        tool_values.len(),
        options.get("reasoningEffort").and_then(Value::as_str)
    );
    let agent = Prompty::load_from_value(
        &json!({
            "name": "CutReady",
            "model": {
                "id": model_name,
                "provider": provider_name,
                "apiType": api_type,
                "connection": connection,
                "options": options,
            },
            "tools": tool_values,
        }),
        &LoadContext::default(),
    );
    let context_budget_chars = context_budget(&route.identity.base_model, reported_context_length);
    Ok(ProductionPromptyModel {
        port: Arc::new(PromptyExecutorModelPort::new(agent, executor, processor)),
        provider_name,
        model_name,
        context_budget_chars,
        history_strategy: route.history_strategy,
    })
}

#[derive(Clone)]
pub struct PromptyExecutorModelPort {
    agent: Prompty,
    executor: Arc<dyn Executor>,
    processor: Arc<dyn Processor>,
}

fn effective_model(config: &LlmConfig) -> &str {
    if config.provider != LlmProvider::Anthropic {
        return &config.model;
    }
    match config.model.as_str() {
        "claude-sonnet-4-20250514" => "claude-sonnet-4-6",
        "claude-opus-4-20250514" => "claude-opus-4-8",
        "claude-haiku-3-5-20241022" => "claude-haiku-4-5",
        _ => &config.model,
    }
}

fn effective_endpoint(config: &LlmConfig) -> &str {
    let endpoint = config.endpoint.trim_end_matches('/');
    if endpoint.is_empty() && config.provider == LlmProvider::Openai {
        "https://api.openai.com"
    } else {
        endpoint
    }
}

fn required_bearer_token(config: &LlmConfig) -> Result<&str, String> {
    config
        .bearer_token
        .as_deref()
        .filter(|token| !token.is_empty())
        .ok_or_else(|| "Prompty Foundry execution requires a refreshed Entra bearer token".into())
}

fn foundry_openai_v1_endpoint(endpoint: &str) -> Result<String, String> {
    let endpoint = endpoint.trim_end_matches('/');
    let base = endpoint
        .split_once("/api/projects")
        .map(|(base, _)| base)
        .unwrap_or(endpoint);
    let base = base.replace(".services.ai.azure.com", ".openai.azure.com");
    if base.is_empty() {
        return Err("Prompty Foundry execution requires a resource endpoint".into());
    }
    Ok(format!("{base}/openai/v1"))
}

fn azure_openai_v1_endpoint(endpoint: &str) -> Result<String, String> {
    let endpoint = endpoint.trim_end_matches('/');
    if endpoint.is_empty() {
        return Err("Prompty Azure OpenAI execution requires a resource endpoint".into());
    }
    Ok(format!("{endpoint}/openai/v1"))
}

fn tool_definition_to_prompty_value(tool: &ToolDefinition) -> Result<Value, String> {
    let required = tool
        .function
        .parameters
        .get("required")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect::<std::collections::HashSet<_>>();
    let parameters = tool
        .function
        .parameters
        .get("properties")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .map(|(name, schema)| {
            property_to_prompty_value(name, schema, required.contains(name.as_str()))
        })
        .collect::<Result<Vec<_>, _>>()?;
    Ok(json!({
        "kind": "function",
        "name": tool.function.name,
        "description": tool.function.description,
        "parameters": parameters,
    }))
}

fn property_to_prompty_value(name: &str, schema: &Value, required: bool) -> Result<Value, String> {
    let mut property = schema
        .as_object()
        .cloned()
        .ok_or_else(|| "Prompty tool property schema must be a JSON object".to_string())?;
    let union_key = ["oneOf", "anyOf"]
        .into_iter()
        .find(|key| property.get(*key).is_some());
    if property.get("type").is_none() {
        let key = union_key
            .ok_or_else(|| "Prompty tool property schema is missing a type".to_string())?;
        let variants = property
            .get(key)
            .and_then(Value::as_array)
            .cloned()
            .ok_or_else(|| format!("Prompty tool property schema {key} must be an array"))?;
        let concrete = variants
            .iter()
            .filter(|variant| variant.get("type").and_then(Value::as_str) != Some("null"))
            .collect::<Vec<_>>();
        let nullable = concrete.len() != variants.len();
        if nullable && concrete.len() == 1 {
            let mut value = property_to_prompty_value(name, concrete[0], required)?;
            value["nullable"] = Value::Bool(true);
            if value.get("description").is_none() {
                if let Some(description) = property.get("description") {
                    value["description"] = description.clone();
                }
            }
            return Ok(value);
        }

        property.insert("kind".into(), Value::String("union".into()));
        property.insert(
            key.into(),
            Value::Array(
                variants
                    .iter()
                    .map(|variant| property_to_prompty_value("", variant, false))
                    .collect::<Result<Vec<_>, _>>()?,
            ),
        );
    }
    property.insert("name".into(), Value::String(name.into()));
    property.insert("required".into(), Value::Bool(required));
    if let Some(kind) = property.remove("type") {
        property.insert("kind".into(), kind);
    }
    if let Some(enum_values) = property.remove("enum") {
        property.insert("enumValues".into(), enum_values);
    }
    if let Some(Value::Object(properties)) = property.remove("properties") {
        let nested_required = schema
            .get("required")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect::<std::collections::HashSet<_>>();
        property.insert(
            "properties".into(),
            Value::Array(
                properties
                    .iter()
                    .map(|(nested_name, nested_schema)| {
                        property_to_prompty_value(
                            nested_name,
                            nested_schema,
                            nested_required.contains(nested_name.as_str()),
                        )
                    })
                    .collect::<Result<Vec<_>, _>>()?,
            ),
        );
    }
    if let Some(items) = property.get_mut("items") {
        *items = property_to_prompty_value("", items, false)?;
    }
    Ok(Value::Object(property))
}

impl PromptyExecutorModelPort {
    pub fn new(agent: Prompty, executor: Arc<dyn Executor>, processor: Arc<dyn Processor>) -> Self {
        Self {
            agent,
            executor,
            processor,
        }
    }

    /// Introspection accessor for the underlying Prompty agent.
    ///
    /// Exposed so host-side integration tests can assert on the wire-format
    /// tool schemas (`prompty_openai::tools_to_wire`) produced from the app's
    /// tool definitions without the crate depending on the app's tool set.
    #[doc(hidden)]
    pub fn agent(&self) -> &Prompty {
        &self.agent
    }
}

#[async_trait]
impl ModelPort for PromptyExecutorModelPort {
    async fn invoke(
        &self,
        request: &ModelInvocationRequest,
        cancellation: &CancellationToken,
        stream: &dyn ModelStreamPort,
    ) -> Result<ModelInvocationResponse, PortError> {
        if cancellation.is_cancelled() {
            return Err(PortError::new("Agent run cancelled"));
        }

        let raw_stream = self
            .executor
            .execute_stream_with_context(&self.agent, request, cancellation)
            .await
            .map_err(invoker_error_to_port)?;
        let completed_response = Arc::new(std::sync::Mutex::new(None));
        let observed_completion = completed_response.clone();
        let raw_stream = raw_stream.map(move |chunk| {
            if chunk.get("type").and_then(Value::as_str) == Some("response.completed") {
                if let Some(response) = chunk.get("response") {
                    if let Ok(mut completed) = observed_completion.lock() {
                        *completed = Some(response.clone());
                    }
                }
            }
            chunk
        });
        let mut processed = self
            .processor
            .process_stream(Box::pin(raw_stream))
            .map_err(invoker_error_to_port)?;

        let mut text = String::new();
        let mut tool_calls = Vec::new();
        let mut usage = None;
        loop {
            tokio::select! {
                biased;
                _ = cancellation.cancelled() => {
                    return Err(PortError::new("Agent run cancelled"));
                }
                chunk = processed.next() => {
                    match chunk {
                        Some(StreamChunk::Text(token)) => {
                            text.push_str(&token);
                            stream.emit(ModelStreamChunk::Text(token)).await;
                        }
                        Some(StreamChunk::Thinking(token)) => {
                            stream.emit(ModelStreamChunk::Thinking(token)).await;
                        }
                        Some(StreamChunk::Tool(tool_call)) => {
                            stream.emit(ModelStreamChunk::Provider(json!({
                                "type": "tool_call",
                                "name": tool_call.name,
                                "arguments": tool_call.arguments,
                            }))).await;
                            tool_calls.push(tool_call);
                        }
                        Some(StreamChunk::Usage(value)) => {
                            usage = Some(value);
                        }
                        Some(StreamChunk::Error(message)) => {
                            return Err(PortError::new(message));
                        }
                        Some(StreamChunk::Failure(failure)) => {
                            let message = failure.message().to_string();
                            return if failure.outcome_unknown() {
                                Err(PortError::indeterminate(message))
                            } else {
                                Err(PortError::new(message))
                            };
                        }
                        None => break,
                    }
                }
            }
        }

        let completed_response = completed_response
            .lock()
            .map_err(|error| PortError::new(format!("Stream completion tracking failed: {error}")))?
            .clone();
        if let Some(completed_response) = completed_response {
            let mut response = self
                .processor
                .process_with_context(&self.agent, completed_response.clone(), request)
                .await
                .map_err(invoker_error_to_port)?;
            let has_tool_requests = response
                .tool_requests
                .as_ref()
                .is_some_and(|requests| !requests.is_empty());
            let missing_assistant_messages = response
                .assistant_messages
                .as_ref()
                .is_none_or(|messages| messages.is_empty());
            if missing_assistant_messages {
                if has_tool_requests {
                    response.assistant_messages =
                        Some(responses_function_call_messages(&completed_response));
                } else {
                    // Prompty omits assistant messages for delegated (stateful) Responses
                    // completions, but the turn transcript only records final replies from
                    // assistant_messages.
                    let final_text = match response.output.as_ref() {
                        Some(Value::String(output)) if !output.is_empty() => output.clone(),
                        _ => text,
                    };
                    if !final_text.is_empty() {
                        if matches!(response.output.as_ref(), None | Some(Value::String(_))) {
                            response.output = Some(Value::String(final_text.clone()));
                        }
                        response.assistant_messages =
                            Some(vec![Message::with_text(Role::Assistant, &final_text)]);
                    }
                }
            }
            return Ok(response);
        }

        let mut assistant = if text.is_empty() && !tool_calls.is_empty() {
            Message {
                role: Role::Assistant,
                parts: Vec::new(),
                metadata: Value::Null,
            }
        } else {
            Message::with_text(Role::Assistant, &text)
        };
        if !tool_calls.is_empty() {
            let native_tool_calls = tool_calls
                .iter()
                .map(|tool_call| {
                    json!({
                        "id": tool_call.id,
                        "type": "function",
                        "function": {
                            "name": tool_call.name,
                            "arguments": tool_call.arguments,
                        }
                    })
                })
                .collect::<Vec<_>>();
            assistant.metadata = json!({ "tool_calls": native_tool_calls });
        }
        let tool_requests = tool_calls
            .iter()
            .map(|tool_call| ModelToolRequest {
                id: tool_call.id.clone(),
                name: tool_call.name.clone(),
                arguments: Some(
                    serde_json::from_str(&tool_call.arguments)
                        .unwrap_or_else(|_| Value::String(tool_call.arguments.clone())),
                ),
                metadata: json!({ "arguments_json": tool_call.arguments }),
            })
            .collect::<Vec<_>>();
        let output = tool_requests
            .is_empty()
            .then(|| Value::String(text.clone()));
        Ok(ModelInvocationResponse {
            output,
            assistant_messages: Some(vec![assistant]),
            tool_requests: Some(tool_requests),
            next_context_state: Some(InvocationContextState {
                portability: InvocationContextPortability::Portable,
                delegated_state: Some(Vec::new()),
            }),
            usage: usage
                .map(|usage| {
                    Ok(InvocationUsage {
                        input_tokens: i64::try_from(usage.input_tokens).map_err(|_| {
                            PortError::configuration("usage input token count exceeds Int64 range")
                        })?,
                        output_tokens: i64::try_from(usage.output_tokens).map_err(|_| {
                            PortError::configuration("usage output token count exceeds Int64 range")
                        })?,
                        total_tokens: i64::try_from(usage.total_tokens).map_err(|_| {
                            PortError::configuration("usage total token count exceeds Int64 range")
                        })?,
                    })
                })
                .transpose()?,
            metadata: Value::Null,
        })
    }
}

fn invoker_error_to_port(error: InvokerError) -> PortError {
    match error {
        InvokerError::ExecuteIndeterminate { message, metadata } => {
            PortError::indeterminate_with_metadata(message, metadata)
        }
        error if !error.is_retryable() => PortError::non_retryable(error.to_string()),
        error => PortError::new(error.to_string()),
    }
}

/// Run a single, tool-free Prompty turn and return the assistant reply.
///
/// Used by callers that need a one-shot completion (e.g., the simple `agent_chat`
/// command and transcript-grounded video import) without the full agentic loop.
pub async fn one_shot_chat(
    config: &LlmConfig,
    messages: &[harness_contract::execution::ChatMessage],
) -> Result<harness_contract::execution::ChatMessage, String> {
    let model = build_production_model(config, None, Vec::new())?;
    let prompty_messages = messages
        .iter()
        .map(crate::runner::native_to_prompty_message)
        .collect::<Result<Vec<_>, _>>()?;
    let request = ModelInvocationRequest {
        context: ModelInvocationContextSnapshot {
            id: "one-shot".into(),
            session_id: "one-shot".into(),
            turn_id: "one-shot".into(),
            invocation_id: "one-shot".into(),
            iteration: 0,
            messages: prompty_messages,
            decisions: Some(Vec::new()),
            stable_prefix_messages: 0,
            context_state: InvocationContextState {
                portability: InvocationContextPortability::Portable,
                delegated_state: Some(Vec::new()),
            },
            metadata: Value::Null,
        },
    };
    let response = model
        .port
        .invoke(&request, &CancellationToken::new(), &NoopModelStreamPort)
        .await
        .map_err(|error| error.to_string())?;
    let assistant = response
        .assistant_messages
        .as_deref()
        .and_then(|messages| messages.first())
        .ok_or_else(|| "Model returned no assistant message".to_string())?;
    crate::runner::prompty_to_native_message(assistant)
}

fn responses_function_call_messages(response: &Value) -> Vec<Message> {
    response
        .get("output")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|item| item.get("type").and_then(Value::as_str) == Some("function_call"))
        .map(|item| {
            let id = item
                .get("call_id")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let name = item.get("name").and_then(Value::as_str).unwrap_or_default();
            let arguments = item
                .get("arguments")
                .and_then(Value::as_str)
                .unwrap_or("{}");
            Message {
                role: Role::Assistant,
                parts: Vec::new(),
                metadata: json!({
                    "responses_function_call": item,
                    "tool_calls": [{
                        "id": id,
                        "type": "function",
                        "function": {
                            "name": name,
                            "arguments": arguments,
                        },
                    }],
                }),
            }
        })
        .collect()
}

#[cfg(test)]
#[path = "model_tests.rs"]
mod tests;
