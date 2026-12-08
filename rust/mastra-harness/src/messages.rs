//!
//! Key order follows the recorded fixture; `serde_json` keeps insertion order.

use crate::env::iso_from_unix_ms;
use crate::request::Model;
use serde_json::{Value, json};

/// One attached part of a user turn, in the order the model reads it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Attachment {
    /// A text file, already rendered as a fenced `[File: name]` text block.
    Text(String),
    /// A binary file: base64 `data` (no `data:` prefix) with its media type.
    File {
        media_type: String,
        data: String,
        filename: Option<String>,
    },
}

/// One user turn: the typed text, its attachments, and the authenticated author's id.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UserTurn {
    pub text: String,
    pub attachments: Vec<Attachment>,
    pub author: Option<String>,
}

impl UserTurn {
    /// A turn of plain text with no attachments and no recorded author.
    pub fn text(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            attachments: Vec::new(),
            author: None,
        }
    }
}

pub const APPROVAL_RESUME_SCHEMA: &str = r#"{"$schema":"http://json-schema.org/draft-07/schema#","type":"object","properties":{"approved":{"type":"boolean","description":"Controls if the tool call is approved or not, should be true when approved and false when declined"},"reason":{"description":"Optional explanation for the decision, surfaced to the model when the tool call is declined","type":"string"}},"required":["approved"],"additionalProperties":false}"#;

/// Signal message emitted when the user sends a turn.
pub fn user_signal_event(id: &str, turn: &UserTurn, ts: &str) -> Value {
    let mut signal = json!({
        "id": id, "type": "user", "tagName": "user", "contents": turn.text,
        "createdAt": ts, "acceptedAt": ts });
    if let Some(author) = &turn.author {
        signal["author"] = json!({ "id": author });
    }
    json!({
        "id": id,
        "role": "signal",
        "content": {
            "format": 2,
            "parts": [{ "type": "data-user-message", "data": signal.clone() }],
            "metadata": { "signal": signal }
        },
        "createdAt": ts
    })
}

/// Stored row for the user signal: the typed text, then the attachments in order.
pub fn user_row(id: &str, thread_id: &str, resource_id: &str, turn: &UserTurn, ts: &str) -> Value {
    let mut signal = json!({
        "id": id, "type": "user", "tagName": "user",
        "createdAt": ts, "acceptedAt": ts });
    if let Some(author) = &turn.author {
        signal["author"] = json!({ "id": author });
    }
    let mut parts = vec![json!({ "type": "text", "text": turn.text, "createdAt": ts })];
    for attachment in &turn.attachments {
        parts.push(match attachment {
            Attachment::Text(text) => json!({ "type": "text", "text": text, "createdAt": ts }),
            Attachment::File {
                media_type,
                data,
                filename,
            } => {
                let mut part = json!({ "type": "file", "data": data, "mediaType": media_type });
                if let Some(filename) = filename {
                    part["filename"] = json!(filename);
                }
                part
            }
        });
    }
    json!({
        "id": id,
        "type": "user",
        "createdAt": ts,
        "threadId": thread_id,
        "resourceId": resource_id,
        "content": {
            "format": 2,
            "parts": parts,
            "metadata": { "signal": signal }
        },
        "role": "signal"
    })
}

/// The `data-signal` stream event a drained signal emits, before the step finishes.
pub fn signal_event(signal: &factory_turn::signal_queue::QueuedSignal) -> Value {
    json!({
        "type": "data-signal",
        "data": signal_data(signal),
        "transient": true
    })
}

/// The transcript row a drained signal stores: a `signal` role message with one text part.
pub fn signal_row(
    signal: &factory_turn::signal_queue::QueuedSignal,
    thread_id: &str,
    resource_id: &str,
) -> Value {
    json!({
        "id": signal.id,
        "type": signal.signal_type,
        "createdAt": iso_from_unix_ms(signal.created_at_ms),
        "threadId": thread_id,
        "resourceId": resource_id,
        "content": {
            "format": 2,
            "parts": [{
                "type": "text",
                "text": signal.signal.contents,
                "createdAt": signal.created_at_ms
            }],
            "metadata": { "signal": signal_data(signal) }
        },
        "role": "signal"
    })
}

fn signal_data(signal: &factory_turn::signal_queue::QueuedSignal) -> Value {
    json!({
        "id": signal.id,
        "type": signal.signal_type,
        "tagName": signal.signal.tag_name,
        "contents": signal.signal.contents,
        "createdAt": iso_from_unix_ms(signal.created_at_ms),
        "acceptedAt": iso_from_unix_ms(signal.accepted_at_ms),
        "attributes": signal.signal.attributes
    })
}

/// Assistant message opened for a streamed text item; text arrives as deltas.
pub fn text_start_event(model: &Model, id: &str, thread_id: &str, ts: &str) -> Value {
    json!({
        "id": id,
        "threadId": thread_id,
        "role": "assistant",
        "content": {
            "format": 2,
            "parts": [{ "type": "text", "text": "" }],
            "metadata": { "modelId": model.id, "provider": model.provider }
        },
        "createdAt": ts
    })
}

/// Assistant message announcing a completed function call.
pub fn tool_call_start_event(
    model: &Model,
    id: &str,
    thread_id: &str,
    call_id: &str,
    name: &str,
    args: &Value,
    ts: &str,
) -> Value {
    json!({
        "id": id,
        "threadId": thread_id,
        "role": "assistant",
        "content": {
            "format": 2,
            "parts": [{ "type": "tool-invocation", "toolInvocation": {
                "state": "call", "toolCallId": call_id, "toolName": name, "args": args } }],
            "metadata": { "modelId": model.id, "provider": model.provider }
        },
        "createdAt": ts
    })
}

/// Stored assistant text row. `item_id` is recorded only when the reply completed; `error`,
/// when set, is stored after the text.
pub struct TextRow<'a> {
    pub model: &'a Model,
    pub id: &'a str,
    pub thread_id: &'a str,
    pub resource_id: &'a str,
    pub text: &'a str,
    pub item_id: Option<&'a str>,
    pub error: Option<Value>,
    pub ts: &'a str,
}

pub fn text_row(row: TextRow<'_>) -> Value {
    let TextRow {
        model,
        id,
        thread_id,
        resource_id,
        text,
        item_id,
        error,
        ts,
    } = row;
    let mut text_part = json!({ "type": "text", "text": text });
    if let Some(item_id) = item_id {
        text_part["providerMetadata"] = json!({ "openai": { "itemId": item_id } });
    }
    text_part["createdAt"] = json!(ts);
    let mut parts = vec![text_part];
    if let Some(error) = error {
        parts.push(json!({ "type": "error", "error": error, "createdAt": ts }));
    }
    json!({
        "id": id,
        "type": "text",
        "createdAt": ts,
        "threadId": thread_id,
        "resourceId": resource_id,
        "content": {
            "format": 2,
            "parts": parts,
            "content": text,
            "metadata": { "modelId": model.id, "provider": model.provider }
        },
        "role": "assistant"
    })
}

/// Stored assistant row for a function call that waits on approval.
pub fn tool_approval_row(
    model: &Model,
    id: &str,
    thread_id: &str,
    resource_id: &str,
    call: &ToolCallRecord<'_>,
    run_id: &str,
    ts: &str,
) -> Value {
    json!({
        "id": id,
        "type": "text",
        "createdAt": ts,
        "threadId": thread_id,
        "resourceId": resource_id,
        "content": {
            "format": 2,
            "parts": [{ "type": "tool-invocation", "toolInvocation": {
                "state": "call", "toolCallId": call.call_id, "toolName": call.name,
                "args": call.args },
                "providerMetadata": { "openai": { "itemId": call.item_id } }, "createdAt": ts }],
            "metadata": {
                "modelId": model.id,
                "provider": model.provider,
                "pendingToolApprovals": { (call.call_id): {
                    "toolCallId": call.call_id,
                    "toolName": call.name,
                    "args": call.args,
                    "type": "approval",
                    "runId": run_id,
                    "resumeSchema": APPROVAL_RESUME_SCHEMA } }
            }
        },
        "role": "assistant"
    })
}

/// Function call parsed from the stream, before it is persisted.
pub struct ToolCallRecord<'a> {
    pub call_id: &'a str,
    pub name: &'a str,
    pub item_id: &'a str,
    pub args: &'a Value,
}

/// Stored row for a failed provider call.
pub fn provider_error_row(
    model: &Model,
    id: &str,
    thread_id: &str,
    resource_id: &str,
    status: u16,
    response_body: &str,
    ts: &str,
) -> Value {
    let reason = serde_json::from_str::<Value>(response_body)
        .ok()
        .and_then(|v| v.get("error").and_then(Value::as_str).map(str::to_owned));
    json!({
        "id": id,
        "type": "text",
        "createdAt": ts,
        "threadId": thread_id,
        "resourceId": resource_id,
        "content": {
            "format": 2,
            "parts": [{ "type": "error", "error": {
                "name": "AI_APICallError",
                "message": status_text(status),
                "statusCode": status,
                "responseBody": response_body,
                "modelId": model.id,
                "reason": reason },
                "createdAt": ts }]
        },
        "role": "assistant"
    })
}

fn status_text(status: u16) -> String {
    match status {
        400 => "Bad Request".to_owned(),
        401 => "Unauthorized".to_owned(),
        403 => "Forbidden".to_owned(),
        404 => "Not Found".to_owned(),
        408 => "Request Timeout".to_owned(),
        409 => "Conflict".to_owned(),
        429 => "Too Many Requests".to_owned(),
        500 => "Internal Server Error".to_owned(),
        502 => "Bad Gateway".to_owned(),
        503 => "Service Unavailable".to_owned(),
        504 => "Gateway Timeout".to_owned(),
        other => format!("HTTP {other}"),
    }
}
