//! Stream payloads and stored rows the controller produces for one turn.
//! Shapes follow the captured `@mastra/core` agent-controller turn: the
//! `message_start` payloads a subscriber sees, and the storage-form rows the
//! thread keeps afterwards.

use serde_json::{Value, json};

use crate::text_token_estimate::{observational_memory_text_annotation, TextTokenEstimateError};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AuthorId<'a>(&'a str);

impl<'a> AuthorId<'a> {
    pub fn new(id: &'a str) -> Option<Self> {
        (!id.is_empty()).then_some(Self(id))
    }

    fn json(self) -> Value {
        json!({"id": self.0})
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AuthenticatedTurn<'a> {
    pub author: AuthorId<'a>,
    pub accepted_at: &'a str,
}

pub(crate) struct UserSignal<'a> {
    id: &'a str,
    text: &'a str,
    now: &'a str,
    authenticated: Option<AuthenticatedTurn<'a>>,
}

impl<'a> UserSignal<'a> {
    pub(crate) fn new(
        id: &'a str,
        text: &'a str,
        now: &'a str,
        authenticated: Option<AuthenticatedTurn<'a>>,
    ) -> Self {
        Self {
            id,
            text,
            now,
            authenticated,
        }
    }

    fn accepted_at(&self) -> &str {
        self.authenticated.map_or(self.now, |turn| turn.accepted_at)
    }

    pub(crate) fn start(&self) -> Value {
        let mut signal = json!({
            "id": self.id, "type": "user", "tagName": "user",
            "contents": self.text, "createdAt": self.now, "acceptedAt": self.accepted_at(),
        });
        if let Some(turn) = self.authenticated {
            signal["author"] = turn.author.json();
            signal["providerOptions"] = json!({"mastra": {"author": turn.author.json()}});
        }
        json!({
            "id": self.id,
            "role": "signal",
            "content": {
                "format": 2,
                "parts": [{"type": "data-user-message", "data": signal.clone()}],
                "metadata": {"signal": signal},
            },
            "createdAt": self.now,
        })
    }

    pub(crate) fn row(&self, thread: &str, resource: &str) -> Value {
        let mut content = json!({
            "format": 2,
            "parts": [{"type": "text", "text": self.text, "createdAt": self.now}],
        });
        let mut signal = json!({
            "id": self.id, "type": "user", "tagName": "user",
            "createdAt": self.now, "acceptedAt": self.accepted_at(),
        });
        if let Some(turn) = self.authenticated {
            signal["author"] = turn.author.json();
            content["providerMetadata"] = json!({"mastra": {"author": turn.author.json()}});
        }
        content["metadata"] = json!({"signal": signal});
        json!({
            "id": self.id,
            "role": "signal",
            "createdAt": self.now,
            "threadId": thread,
            "resourceId": resource,
            "type": "user",
            "content": content,
        })
    }
}

/// The assistant message's metadata: model and provider labels.
pub fn assistant_metadata(model: &str, provider: &str) -> Value {
    json!({"modelId": model, "provider": provider})
}

/// The assistant `message_start` payload.
pub fn assistant_start(
    id: &str,
    thread: &str,
    now: &str,
    parts: Vec<Value>,
    metadata: Value,
) -> Value {
    json!({
        "id": id,
        "threadId": thread,
        "role": "assistant",
        "content": {"format": 2, "parts": parts, "metadata": metadata},
        "createdAt": now,
    })
}

/// A text part as the stream opens it, before any delta.
pub fn empty_text_part() -> Value {
    json!({"type": "text", "text": ""})
}

/// A tool call part as the stream opens it.
pub fn call_part(call_id: &str, name: &str, args: &Value) -> Value {
    json!({"type": "tool-invocation", "toolInvocation": {
        "state": "call", "toolCallId": call_id, "toolName": name, "args": args,
    }})
}

/// A tool call part once its result is in, as the stream reports it.
pub fn result_part(call_id: &str, name: &str, args: &Value, result: &Value) -> Value {
    json!({"type": "tool-invocation", "toolInvocation": {
        "state": "result", "toolCallId": call_id, "toolName": name,
        "args": args, "result": result, "isError": false,
    }})
}

/// A tool call part once its result is in, as stored. `asked` marks a call
/// the user approved; yolo calls run without an approval request, so they
/// carry none.
pub fn stored_tool_part(
    call_id: &str,
    name: &str,
    args: &Value,
    result: &Value,
    now: &str,
    asked: bool,
) -> Value {
    let mut part = json!({
        "type": "tool-invocation",
        "toolInvocation": {
            "state": "result",
            "result": result,
            "toolCallId": call_id,
            "toolName": name,
            "args": args,
        },
        "updatedAt": now,
    });
    if asked {
        part["toolInvocation"]["approval"] = json!({"id": call_id, "approved": true});
    }
    part
}

/// A tool call part the user declined, as the stream reports it.
pub fn denied_call_part(call_id: &str, name: &str, args: &Value, reason: &str) -> Value {
    json!({"type": "tool-invocation", "toolInvocation": denied_invocation(call_id, name, args, reason)})
}

/// A declined tool call part, as stored.
pub fn denied_tool_part(call_id: &str, name: &str, args: &Value, reason: &str, now: &str) -> Value {
    json!({
        "type": "tool-invocation",
        "toolInvocation": denied_invocation(call_id, name, args, reason),
        "updatedAt": now,
    })
}

fn denied_invocation(call_id: &str, name: &str, args: &Value, reason: &str) -> Value {
    json!({
        "state": "output-denied",
        "toolCallId": call_id,
        "toolName": name,
        "args": args,
        "approval": {"id": call_id, "approved": false, "reason": reason},
    })
}

/// The boundary the stored message places after a tool step.
pub fn step_start_part(now: &str) -> Value {
    json!({"type": "step-start", "createdAt": now})
}

/// A text part with its final text, as stored.
pub fn text_part(text: &str, now: &str) -> Value {
    json!({"type": "text", "text": text, "createdAt": now})
}

/// The error part a failed step stores.
pub fn error_part(error: Value, now: &str) -> Value {
    json!({"type": "error", "error": error, "createdAt": now})
}

/// A storage-form assistant row. `content_text` is the flat text the
/// completed text message keeps beside its parts; `metadata` is absent on
/// rows the controller writes for failed or aborted steps.
pub fn stored_assistant(
    id: &str,
    thread: &str,
    resource: &str,
    now: &str,
    parts: Vec<Value>,
    content_text: Option<&str>,
    metadata: Option<Value>,
) -> Value {
    let mut content = json!({"format": 2, "parts": parts});
    if let Some(map) = content.as_object_mut() {
        if let Some(text) = content_text {
            map.insert("content".to_owned(), json!(text));
        }
        if let Some(metadata) = metadata {
            map.insert("metadata".to_owned(), metadata);
        }
    }
    json!({
        "id": id,
        "role": "assistant",
        "createdAt": now,
        "threadId": thread,
        "resourceId": resource,
        "type": "text",
        "content": content,
    })
}

/// The stored-capture row key order, with the row timestamp last.
const ROW_KEYS: [&str; 7] = [
    "id",
    "role",
    "type",
    "content",
    "resourceId",
    "threadId",
    "createdAt",
];

/// Finalizes one row as the authenticated turn stores it, at the original
/// stage: every part timestamp becomes the epoch milliseconds the original
/// stage stamps with, each real text part carries its token estimate beside
/// any provider metadata already on the part, an assistant row takes the
/// storage default type, and the row's keys take the stored-capture order
/// with the row timestamp last.
pub(crate) fn finalize_row(row: Value, millis: u64) -> Result<Value, TextTokenEstimateError> {
    let mut object = row;
    if let Some(parts) = object
        .get_mut("content")
        .and_then(|content| content.get_mut("parts"))
        .and_then(Value::as_array_mut)
    {
        for part in parts.iter_mut() {
            part["createdAt"] = json!(millis);
            if part.get("type").and_then(Value::as_str) != Some("text") {
                continue;
            }
            let Some(text) = part.get("text").and_then(Value::as_str) else {
                continue;
            };
            let estimate = observational_memory_text_annotation(text)?.to_json_value();
            let Some(map) = part.as_object_mut() else {
                continue;
            };
            let metadata = map
                .entry("providerMetadata".to_owned())
                .or_insert_with(|| json!({"mastra": {}}));
            let Some(mastra) = metadata
                .as_object_mut()
                .and_then(|provider| provider.get_mut("mastra"))
                .and_then(Value::as_object_mut)
            else {
                continue;
            };
            mastra
                .entry("tokenEstimate".to_owned())
                .or_insert(estimate);
        }
    }
    if object.get("role").and_then(Value::as_str) == Some("assistant") {
        object["type"] = json!("v2");
    }
    let Value::Object(mut map) = object else {
        return Ok(object);
    };
    let mut stored = serde_json::Map::new();
    for key in ROW_KEYS {
        if let Some(value) = map.shift_remove(key) {
            stored.insert(key.to_owned(), value);
        }
    }
    for (key, value) in map {
        stored.insert(key, value);
    }
    Ok(Value::Object(stored))
}
