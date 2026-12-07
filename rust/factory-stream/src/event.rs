//! Typed view of the agent-controller session events that the stream carries
//! (`@mastra/core` agent-controller). Only the fields Factory reads are kept.
//! Unknown event types decode to `Other`, so a new upstream event never
//! breaks a stream.

use std::fmt;

use serde_json::Value;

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

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ControllerEvent {
    AgentStart,
    DisplayStateChanged,
    MessageStart {
        id: String,
        role: String,
    },
    /// A text delta for the message `id`. Other update kinds are `Other` on
    /// the message update; only text is accumulated into the transcript.
    TextDelta {
        id: String,
        delta: String,
    },
    MessageUpdate {
        id: String,
    },
    MessageEnd {
        id: String,
    },
    UsageUpdate {
        usage: Vec<(String, u64)>,
    },
    Error {
        message: String,
    },
    AgentEnd {
        reason: String,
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
        "message_update" => {
            let id = str_field(payload, "id")?.to_owned();
            let inner = object(payload, "event")?;
            match str_field(inner, "type")? {
                "text-delta" => ControllerEvent::TextDelta {
                    id,
                    delta: str_field(inner, "delta")?.to_owned(),
                },
                _ => ControllerEvent::MessageUpdate { id },
            }
        }
        "message_end" => ControllerEvent::MessageEnd {
            id: str_field(payload, "id")?.to_owned(),
        },
        "usage_update" => ControllerEvent::UsageUpdate {
            usage: usage_counts(object(payload, "usage")?),
        },
        "error" => ControllerEvent::Error {
            message: error_message(payload)?,
        },
        "agent_end" => ControllerEvent::AgentEnd {
            reason: str_field(payload, "reason")?.to_owned(),
        },
        other => ControllerEvent::Other {
            event_type: other.to_owned(),
        },
    })
}

/// Usage fields the run audit sums (`USAGE_FIELDS` in `run-audit.js`), in
/// the order the original lists them. Non-numeric values are ignored.
pub const USAGE_FIELDS: [&str; 8] = [
    "promptTokens",
    "completionTokens",
    "totalTokens",
    "reasoningTokens",
    "cachedInputTokens",
    "cacheCreationInputTokens",
    "cacheCreationInputTokens5m",
    "cacheCreationInputTokens1h",
];

fn usage_counts(usage: &Value) -> Vec<(String, u64)> {
    USAGE_FIELDS
        .iter()
        .filter_map(|field| {
            usage
                .get(*field)
                .and_then(Value::as_u64)
                .map(|value| ((*field).to_owned(), value))
        })
        .collect()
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
