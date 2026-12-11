//!
//! Key order follows the recorded fixture; `serde_json` keeps insertion order.

use crate::request::{MODEL, PROVIDER};
use serde_json::{Value, json};

pub const APPROVAL_RESUME_SCHEMA: &str = r#"{"$schema":"http://json-schema.org/draft-07/schema#","type":"object","properties":{"approved":{"type":"boolean","description":"Controls if the tool call is approved or not, should be true when approved and false when declined"},"reason":{"description":"Optional explanation for the decision, surfaced to the model when the tool call is declined","type":"string"}},"required":["approved"],"additionalProperties":false}"#;

/// Signal message emitted when the user sends a turn.
pub fn user_signal_event(id: &str, text: &str, ts: &str) -> Value {
    json!({
        "id": id,
        "role": "signal",
        "content": {
            "format": 2,
            "parts": [{ "type": "data-user-message", "data": {
                "id": id, "type": "user", "tagName": "user", "contents": text,
                "createdAt": ts, "acceptedAt": ts } }],
            "metadata": { "signal": {
                "id": id, "type": "user", "tagName": "user", "contents": text,
                "createdAt": ts, "acceptedAt": ts } }
        },
        "createdAt": ts
    })
}

/// Stored row for the user signal.
pub fn user_row(id: &str, thread_id: &str, resource_id: &str, text: &str, ts: &str) -> Value {
    json!({
        "id": id,
        "type": "user",
        "createdAt": ts,
        "threadId": thread_id,
        "resourceId": resource_id,
        "content": {
            "format": 2,
            "parts": [{ "type": "text", "text": text, "createdAt": ts }],
            "metadata": { "signal": {
                "id": id, "type": "user", "tagName": "user",
                "createdAt": ts, "acceptedAt": ts } }
        },
        "role": "signal"
    })
}

/// Assistant message opened for a streamed text item; text arrives as deltas.
pub fn text_start_event(id: &str, thread_id: &str, ts: &str) -> Value {
    json!({
        "id": id,
        "threadId": thread_id,
        "role": "assistant",
        "content": {
            "format": 2,
            "parts": [{ "type": "text", "text": "" }],
            "metadata": { "modelId": MODEL, "provider": PROVIDER }
        },
        "createdAt": ts
    })
}

/// Assistant message announcing a completed function call.
pub fn tool_call_start_event(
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
            "metadata": { "modelId": MODEL, "provider": PROVIDER }
        },
        "createdAt": ts
    })
}

<<<<<<< HEAD
/// Stored assistant text row. `item_id` is recorded only when the reply completed; `error`,
/// when set, is stored after the text.
=======
/// Stored assistant text row.
>>>>>>> origin/main
pub fn text_row(
    id: &str,
    thread_id: &str,
    resource_id: &str,
    text: &str,
<<<<<<< HEAD
    item_id: Option<&str>,
    error: Option<Value>,
    ts: &str,
) -> Value {
    let mut text_part = json!({ "type": "text", "text": text });
    if let Some(item_id) = item_id {
        text_part["providerMetadata"] = json!({ "openai": { "itemId": item_id } });
    }
    text_part["createdAt"] = json!(ts);
    let mut parts = vec![text_part];
    if let Some(error) = error {
        parts.push(json!({ "type": "error", "error": error, "createdAt": ts }));
    }
=======
    item_id: &str,
    ts: &str,
) -> Value {
>>>>>>> origin/main
    json!({
        "id": id,
        "type": "text",
        "createdAt": ts,
        "threadId": thread_id,
        "resourceId": resource_id,
        "content": {
            "format": 2,
<<<<<<< HEAD
            "parts": parts,
=======
            "parts": [{ "type": "text", "text": text,
                "providerMetadata": { "openai": { "itemId": item_id } }, "createdAt": ts }],
>>>>>>> origin/main
            "content": text,
            "metadata": { "modelId": MODEL, "provider": PROVIDER }
        },
        "role": "assistant"
    })
}

/// Stored assistant row for a function call that waits on approval.
pub fn tool_approval_row(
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
                "modelId": MODEL,
                "provider": PROVIDER,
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
                "modelId": MODEL,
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
