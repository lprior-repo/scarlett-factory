//! Typed view of the agent-controller session events that the stream carries
//! (`@mastra/core` agent-controller). Only the fields Factory reads are kept.
//! Unknown event types decode to `Other`, so a new upstream event never
//! breaks a stream.

use std::fmt;

use serde_json::Value;

use crate::run_audit::usage_counts;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StreamError {
    /// The payload is JSON but lacks a field the event type requires.
    Malformed(String),
    /// The session is unknown to the caller's tenant. Reported the same way
    /// for a missing and a foreign session, so ids do not leak across tenants.
    NotFound,
}

impl StreamError {
    /// The HTTP status the stream route answers with.
    pub fn status(&self) -> u16 {
        match self {
            StreamError::Malformed(_) => 400,
            StreamError::NotFound => 404,
        }
    }
}

impl fmt::Display for StreamError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            StreamError::Malformed(reason) => write!(f, "malformed session event: {reason}"),
            StreamError::NotFound => f.write_str("session not found"),
        }
    }
}

impl std::error::Error for StreamError {}

#[derive(Debug, Clone, PartialEq)]
pub enum ControllerEvent {
    AgentStart,
    DisplayStateChanged,
    MessageStart {
        id: String,
        role: String,
    },
    TextDelta {
        id: String,
        delta: String,
    },
    ReasoningDelta {
        id: String,
        index: u64,
        delta: String,
    },
    MessagePart {
        id: String,
        index: u64,
        part: Value,
    },
    MessageUpdate {
        id: String,
    },
    MessageEnd {
        id: String,
    },
    ToolStart {
        tool_call_id: String,
        tool_name: String,
        args: Value,
    },
    ToolEnd {
        tool_call_id: String,
        result: Value,
        is_error: bool,
        denied: bool,
    },
    ToolSuspended {
        tool_call_id: String,
    },
    ToolSuspensionCancelled {
        tool_call_id: String,
    },
    UsageUpdate {
        usage: Vec<(String, f64)>,
    },
    Error {
        message: String,
    },
    AgentEnd {
        reason: Option<String>,
    },
    /// Any other event type, kept by name.
    Other {
        event_type: String,
    },
}

/// Decodes one payload. `Malformed` for a non-object, a missing `type`, or a
/// known type missing a required field.
pub fn decode(payload: &Value) -> Result<ControllerEvent, StreamError> {
    let event_type = str_field(payload, "type")?;
    Ok(match event_type {
        "agent_start" => ControllerEvent::AgentStart,
        "display_state_changed" => ControllerEvent::DisplayStateChanged,
        "message_start" => {
            let message = object(payload, "message")?;
            ControllerEvent::MessageStart {
                id: str_field(message, "id")?.to_owned(),
                role: str_field(message, "role")?.to_owned(),
            }
        }
        "message_update" => decode_message_update(payload)?,
        "message_end" => ControllerEvent::MessageEnd {
            id: str_field(payload, "id")?.to_owned(),
        },
        "tool_start" => ControllerEvent::ToolStart {
            tool_call_id: str_field(payload, "toolCallId")?.to_owned(),
            tool_name: str_field(payload, "toolName")?.to_owned(),
            args: payload.get("args").cloned().unwrap_or(Value::Null),
        },
        "tool_end" => ControllerEvent::ToolEnd {
            tool_call_id: str_field(payload, "toolCallId")?.to_owned(),
            result: payload.get("result").cloned().unwrap_or(Value::Null),
            is_error: payload
                .get("isError")
                .and_then(Value::as_bool)
                .ok_or_else(|| {
                    StreamError::Malformed("missing boolean field isError".to_owned())
                })?,
            denied: payload.get("denied").and_then(Value::as_bool) == Some(true),
        },
        "tool_suspended" => ControllerEvent::ToolSuspended {
            tool_call_id: str_field(payload, "toolCallId")?.to_owned(),
        },
        "tool_suspension_cancelled" => ControllerEvent::ToolSuspensionCancelled {
            tool_call_id: str_field(payload, "toolCallId")?.to_owned(),
        },
        "usage_update" => ControllerEvent::UsageUpdate {
            usage: usage_counts(object(payload, "usage")?),
        },
        "error" => ControllerEvent::Error {
            message: error_message(payload)?,
        },
        "agent_end" => ControllerEvent::AgentEnd {
            reason: if payload.get("reason").is_some() {
                Some(str_field(payload, "reason")?.to_owned())
            } else {
                None
            },
        },
        other => ControllerEvent::Other {
            event_type: other.to_owned(),
        },
    })
}

fn decode_message_update(payload: &Value) -> Result<ControllerEvent, StreamError> {
    let id = str_field(payload, "id")?.to_owned();
    let inner = object(payload, "event")?;
    Ok(match str_field(inner, "type")? {
        "text-delta" => ControllerEvent::TextDelta {
            id,
            delta: str_field(inner, "delta")?.to_owned(),
        },
        "reasoning-delta" => ControllerEvent::ReasoningDelta {
            id,
            index: index_field(inner)?,
            delta: str_field(inner, "delta")?.to_owned(),
        },
        "part" => ControllerEvent::MessagePart {
            id,
            index: index_field(inner)?,
            part: object(inner, "part")?.clone(),
        },
        _ => ControllerEvent::MessageUpdate { id },
    })
}

fn index_field(value: &Value) -> Result<u64, StreamError> {
    value
        .get("index")
        .and_then(Value::as_u64)
        .ok_or_else(|| StreamError::Malformed("missing field index".to_owned()))
}

/// `error` payloads carry `error: { message }` or a bare string.
fn error_message(payload: &Value) -> Result<String, StreamError> {
    match payload.get("error") {
        Some(Value::String(text)) => Ok(text.clone()),
        Some(error) => Ok(str_field(error, "message")?.to_owned()),
        None => Err(StreamError::Malformed("missing field error".to_owned())),
    }
}

fn str_field<'a>(value: &'a Value, key: &str) -> Result<&'a str, StreamError> {
    value
        .get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| StreamError::Malformed(format!("missing string field {key}")))
}

fn object<'a>(value: &'a Value, key: &str) -> Result<&'a Value, StreamError> {
    match value.get(key) {
        Some(inner) if inner.is_object() => Ok(inner),
        _ => Err(StreamError::Malformed(format!(
            "missing object field {key}"
        ))),
    }
}

/// Whether the original's `RUN_MAY_HAVE_CHANGED` set (`live-sessions.js`)
/// asks for a feed touch on this event.
pub fn may_change_run(event: &ControllerEvent) -> bool {
    match event {
        ControllerEvent::AgentStart => true,
        ControllerEvent::Other { event_type } => matches!(
            event_type.as_str(),
            "thread_changed" | "thread_created" | "thread_deleted"
        ),
        _ => false,
    }
}
