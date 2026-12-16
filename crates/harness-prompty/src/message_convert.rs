//! Conversions between CutReady's native chat messages and Prompty messages.

use prompty::types::{
    ContentPart as PromptyContentPart, ContentPartKind as PromptyContentPartKind, Message, Role,
};
use serde_json::Value;

use harness_contract::execution::{ChatMessage, ContentPart, MessageContent, ToolCall};

pub fn native_to_prompty_message(message: &ChatMessage) -> Result<Message, String> {
    let role = match message.role.as_str() {
        "system" => Role::System,
        "user" => Role::User,
        "assistant" => Role::Assistant,
        "tool" => Role::Tool,
        role => return Err(format!("Unsupported chat message role '{role}'")),
    };
    let parts = match &message.content {
        Some(MessageContent::Text(text)) => vec![PromptyContentPart::text(text)],
        Some(MessageContent::Parts(parts)) => parts
            .iter()
            .map(native_content_part_to_prompty)
            .collect::<Result<Vec<_>, _>>()?,
        None => Vec::new(),
    };
    let mut metadata = serde_json::Map::new();
    if let Some(tool_calls) = &message.tool_calls {
        metadata.insert(
            "tool_calls".into(),
            serde_json::to_value(tool_calls).map_err(|error| error.to_string())?,
        );
    }
    if let Some(tool_call_id) = &message.tool_call_id {
        metadata.insert("tool_call_id".into(), Value::String(tool_call_id.clone()));
    }
    Ok(Message {
        role,
        parts,
        metadata: Value::Object(metadata),
    })
}

pub(crate) fn native_content_part_to_prompty(
    part: &ContentPart,
) -> Result<PromptyContentPart, String> {
    match part {
        ContentPart::Text { text } => Ok(PromptyContentPart::text(text)),
        ContentPart::ImageUrl { image_url } => Ok(PromptyContentPart::image(
            &image_url.url,
            image_url.detail.clone(),
            media_type_from_data_uri(&image_url.url),
        )),
    }
}

pub fn prompty_to_native_message(message: &Message) -> Result<ChatMessage, String> {
    let role = match message.role {
        Role::System => "system",
        Role::Developer => "system",
        Role::User => "user",
        Role::Assistant => "assistant",
        Role::Tool => "tool",
    }
    .to_string();
    let parts = message
        .parts
        .iter()
        .map(prompty_content_part_to_native)
        .collect::<Result<Vec<_>, _>>()?;
    let content = match parts.as_slice() {
        [] => None,
        [ContentPart::Text { text }] => Some(MessageContent::Text(text.clone())),
        _ => Some(MessageContent::Parts(parts)),
    };
    let tool_calls = message
        .metadata
        .get("tool_calls")
        .cloned()
        .map(serde_json::from_value)
        .transpose()
        .map_err(|error| format!("Invalid assistant tool-call metadata: {error}"))?;
    let tool_call_id = message
        .metadata
        .get("tool_call_id")
        .and_then(Value::as_str)
        .map(str::to_string);
    Ok(ChatMessage {
        role,
        content,
        tool_calls,
        tool_call_id,
    })
}

fn prompty_content_part_to_native(part: &PromptyContentPart) -> Result<ContentPart, String> {
    match &part.kind {
        PromptyContentPartKind::TextPart { value } => Ok(ContentPart::Text {
            text: value.clone(),
        }),
        PromptyContentPartKind::ImagePart { source, detail, .. } => Ok(ContentPart::ImageUrl {
            image_url: harness_contract::execution::ImageUrl {
                url: source.clone(),
                detail: detail.clone(),
            },
        }),
        PromptyContentPartKind::FilePart { .. } => {
            Err("CutReady chat messages do not support Prompty file content parts".into())
        }
        PromptyContentPartKind::AudioPart { .. } => {
            Err("CutReady chat messages do not support Prompty audio content parts".into())
        }
    }
}

pub(crate) fn prompty_message_tool_calls(message: &Message) -> Vec<ToolCall> {
    message
        .metadata
        .get("tool_calls")
        .cloned()
        .and_then(|value| serde_json::from_value(value).ok())
        .unwrap_or_default()
}

fn media_type_from_data_uri(source: &str) -> Option<String> {
    source
        .strip_prefix("data:")
        .and_then(|value| value.split_once(';'))
        .map(|(media_type, _)| media_type.to_string())
}

pub(crate) fn prompty_message_text(message: &Message) -> String {
    message
        .parts
        .iter()
        .map(|part| match &part.kind {
            PromptyContentPartKind::TextPart { value } => value.clone(),
            PromptyContentPartKind::ImagePart { .. } => "[image]".into(),
            PromptyContentPartKind::FilePart { .. } => "[file]".into(),
            PromptyContentPartKind::AudioPart { .. } => "[audio]".into(),
        })
        .collect::<Vec<_>>()
        .join("\n")
}

pub(crate) fn prompty_message_chars(messages: &[Message]) -> usize {
    messages
        .iter()
        .map(|message| {
            message
                .parts
                .iter()
                .map(|part| match &part.kind {
                    PromptyContentPartKind::TextPart { value } => value.chars().count(),
                    PromptyContentPartKind::ImagePart { .. } => 200,
                    PromptyContentPartKind::FilePart { .. } => 200,
                    PromptyContentPartKind::AudioPart { .. } => 200,
                })
                .sum::<usize>()
        })
        .sum()
}

pub(crate) fn prompty_message_bytes(message: &Message) -> usize {
    message
        .parts
        .iter()
        .map(|part| match &part.kind {
            PromptyContentPartKind::TextPart { value } => value.len(),
            PromptyContentPartKind::ImagePart { source, .. }
            | PromptyContentPartKind::FilePart { source, .. }
            | PromptyContentPartKind::AudioPart { source, .. } => source.len(),
        })
        .sum()
}
