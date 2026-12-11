//! `MastraDBMessage` and `MessageSource` from `agent/message-list/state/types.d.ts`.
//!
//! Identity and envelope fields are typed. Parts, provider metadata and the AI SDK v4/v5
//! extension fields stay JSON maps so the wire shape round-trips unchanged. Typed part access
//! lands with the merge and tool-update slices. Conversion is hand-written over `serde_json`,
//! which is the crate's only serialization dependency.

use super::created_at::CreatedAt;
use serde_json::{Map, Value};

/// `MessageSource` from `state/types.d.ts`. The dist's `addOne` maps `user` to `input`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MessageSource {
    Memory,
    Response,
    Input,
    System,
    Context,
    User,
}

impl MessageSource {
    pub fn parse(wire: &str) -> Option<Self> {
        Some(match wire {
            "memory" => Self::Memory,
            "response" => Self::Response,
            "input" => Self::Input,
            "system" => Self::System,
            "context" => Self::Context,
            "user" => Self::User,
            _ => return None,
        })
    }

    pub fn wire(self) -> &'static str {
        match self {
            Self::Memory => "memory",
            Self::Response => "response",
            Self::Input => "input",
            Self::System => "system",
            Self::Context => "context",
            Self::User => "user",
        }
    }
}

/// Role on a `MastraDBMessage`. `signal` is the agent-signal role.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    User,
    Assistant,
    System,
    Signal,
}

impl Role {
    fn parse(wire: &str) -> Option<Self> {
        Some(match wire {
            "user" => Self::User,
            "assistant" => Self::Assistant,
            "system" => Self::System,
            "signal" => Self::Signal,
            _ => return None,
        })
    }

    fn wire(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Assistant => "assistant",
            Self::System => "system",
            Self::Signal => "signal",
        }
    }
}

/// `MastraMessageContentV2`. `format` is always 2 in the dist.
#[derive(Clone, Debug, PartialEq)]
pub struct MessageContentV2 {
    pub parts: Vec<Map<String, Value>>,
    pub metadata: Option<Map<String, Value>>,
    pub provider_metadata: Option<Value>,
    /// Other v4 fields (`experimental_attachments`, `content`, `toolInvocations`,
    /// `reasoning`, `annotations`), passed through unchanged.
    pub extra: Map<String, Value>,
}

/// `MastraDBMessage`. `created_at` is the dist's `Date`, parsed and written as ISO-8601.
#[derive(Clone, Debug, PartialEq)]
pub struct MastraDbMessage {
    pub id: String,
    pub role: Role,
    pub created_at: CreatedAt,
    pub thread_id: Option<String>,
    pub resource_id: Option<String>,
    pub message_type: Option<String>,
    pub content: MessageContentV2,
}

impl MastraDbMessage {
    /// Reads the dist's JSON shape. Missing or wrongly typed required fields are errors.
    pub fn from_value(value: &Value) -> Result<Self, String> {
        let record = value.as_object().ok_or("message is not an object")?;
        let text = |key: &str| -> Result<String, String> {
            record
                .get(key)
                .and_then(Value::as_str)
                .map(str::to_owned)
                .ok_or_else(|| format!("{key} is not a string"))
        };
        let optional_text = |key: &str| record.get(key).and_then(Value::as_str).map(str::to_owned);
        let role_wire = text("role")?;
        let role = Role::parse(&role_wire).ok_or_else(|| format!("unknown role {role_wire}"))?;
        let content = record
            .get("content")
            .and_then(Value::as_object)
            .ok_or("content is not an object")?;
        let parts = content
            .get("parts")
            .and_then(Value::as_array)
            .ok_or("content.parts is not an array")?
            .iter()
            .map(|part| part.as_object().cloned().ok_or("part is not an object"))
            .collect::<Result<Vec<_>, _>>()?;
        let mut extra = content.clone();
        for key in ["format", "parts", "metadata", "providerMetadata"] {
            extra.remove(key);
        }
        Ok(Self {
            id: text("id")?,
            role,
            created_at: CreatedAt::parse(&text("createdAt")?)
                .ok_or("createdAt is not a valid date")?,
            thread_id: optional_text("threadId"),
            resource_id: optional_text("resourceId"),
            message_type: optional_text("type"),
            content: MessageContentV2 {
                parts,
                metadata: content.get("metadata").and_then(Value::as_object).cloned(),
                provider_metadata: content.get("providerMetadata").cloned(),
                extra,
            },
        })
    }

    /// Writes the dist's JSON shape. Absent optionals are omitted, as `JSON.stringify` does.
    pub fn to_value(&self) -> Value {
        let mut record = Map::new();
        record.insert("id".into(), Value::String(self.id.clone()));
        record.insert("role".into(), Value::String(self.role.wire().into()));
        record.insert("createdAt".into(), Value::String(self.created_at.to_iso()));
        for (key, field) in [
            ("threadId", &self.thread_id),
            ("resourceId", &self.resource_id),
            ("type", &self.message_type),
        ] {
            if let Some(text) = field {
                record.insert(key.into(), Value::String(text.clone()));
            }
        }
        let mut content = self.content.extra.clone();
        content.insert("format".into(), Value::from(2));
        content.insert(
            "parts".into(),
            Value::Array(
                self.content
                    .parts
                    .iter()
                    .cloned()
                    .map(Value::Object)
                    .collect(),
            ),
        );
        if let Some(metadata) = &self.content.metadata {
            content.insert("metadata".into(), Value::Object(metadata.clone()));
        }
        if let Some(provider) = &self.content.provider_metadata {
            content.insert("providerMetadata".into(), provider.clone());
        }
        record.insert("content".into(), Value::Object(content));
        Value::Object(record)
    }
}
