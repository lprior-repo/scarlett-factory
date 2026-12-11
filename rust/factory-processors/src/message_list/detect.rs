//! Port of `TypeDetector` from `@mastra/core/dist/agent/message-list`: classifies a raw message
//! object by its shape. A predicate returns `Err` exactly where the dist throws: an `in` test on a
//! primitive, iterating a non-array `parts`, or reading `.type` of `null`. Checks run in the dist's
//! order, so the same inputs throw.

mod characteristics;

use serde_json::{Map, Value};

/// A `TypeError` the dist would throw, carried as its message.
pub type Detect<T> = Result<T, String>;

pub struct TypeDetector;

/// JS truthiness of an optional JSON value; an absent value is `undefined`.
fn truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(flag)) => *flag,
        Some(Value::Number(number)) => number.as_f64() != Some(0.0),
        Some(Value::String(text)) => !text.is_empty(),
        Some(_) => true,
    }
}

/// JS `key in value`. Objects and arrays answer; a primitive throws.
fn has(value: &Value, key: &str) -> Detect<bool> {
    match value {
        Value::Object(_) | Value::Array(_) => Ok(has_key(value, key)),
        other => Err(format!("TypeError: cannot use 'in' operator on {other}")),
    }
}

/// `key in value` for an object or array. Arrays answer false: none of the keys tested here is an
/// array property.
fn has_key(value: &Value, key: &str) -> bool {
    matches!(value, Value::Object(map) if map.contains_key(key))
}

/// `value.type` as a string. Only objects carry one.
fn part_type(part: &Value) -> Option<&str> {
    part.get("type").and_then(Value::as_str)
}

impl TypeDetector {
    /// `isMastraDBMessage`: `content` is a `format: 2` object.
    pub fn is_mastra_db_message(msg: &Map<String, Value>) -> Detect<bool> {
        let content = match msg.get("content") {
            Some(content) if truthy(Some(content)) => content,
            _ => return Ok(false),
        };
        if matches!(content, Value::Array(_) | Value::String(_)) {
            return Ok(false);
        }
        Ok(has(content, "format")? && content.get("format").and_then(Value::as_f64) == Some(2.0))
    }

    /// `isMastraMessageV1`: a legacy message carrying a thread or resource id.
    pub fn is_mastra_message_v1(msg: &Map<String, Value>) -> Detect<bool> {
        Ok(!Self::is_mastra_db_message(msg)?
            && (msg.contains_key("threadId") || msg.contains_key("resourceId")))
    }

    /// `isMastraMessage`: either Mastra format.
    pub fn is_mastra_message(msg: &Map<String, Value>) -> Detect<bool> {
        Ok(Self::is_mastra_db_message(msg)? || Self::is_mastra_message_v1(msg)?)
    }

    /// `isAIV4UIMessage`.
    pub fn is_aiv4_ui_message(msg: &Map<String, Value>) -> Detect<bool> {
        Ok(!Self::is_mastra_message(msg)?
            && !Self::is_aiv4_core_message(msg)?
            && msg.contains_key("parts")
            && !Self::has_aiv5_ui_message_characteristics(msg)?)
    }

    /// `isAIV6UIMessage`.
    pub fn is_aiv6_ui_message(msg: &Map<String, Value>) -> Detect<bool> {
        Ok(!Self::is_mastra_message(msg)?
            && !Self::is_aiv4_core_message(msg)?
            && msg.contains_key("parts")
            && Self::has_aiv6_ui_message_characteristics(msg)?)
    }

    /// `isAIV5UIMessage`.
    pub fn is_aiv5_ui_message(msg: &Map<String, Value>) -> Detect<bool> {
        Ok(!Self::is_mastra_message(msg)?
            && !Self::is_aiv6_ui_message(msg)?
            && !Self::is_aiv5_core_message(msg)?
            && msg.contains_key("parts")
            && Self::has_aiv5_ui_message_characteristics(msg)?)
    }

    /// `isAIV4CoreMessage`.
    pub fn is_aiv4_core_message(msg: &Map<String, Value>) -> Detect<bool> {
        Ok(!Self::is_mastra_message(msg)?
            && !msg.contains_key("parts")
            && msg.contains_key("content")
            && !Self::has_aiv5_core_message_characteristics(msg)?)
    }

    /// `isAIV6CoreMessage`.
    pub fn is_aiv6_core_message(msg: &Map<String, Value>) -> Detect<bool> {
        Ok(!Self::is_mastra_message(msg)?
            && !msg.contains_key("parts")
            && msg.contains_key("content")
            && Self::has_aiv6_core_message_characteristics(msg)?)
    }

    /// `isAIV5CoreMessage`.
    pub fn is_aiv5_core_message(msg: &Map<String, Value>) -> Detect<bool> {
        Ok(!Self::is_mastra_message(msg)?
            && !Self::is_aiv6_core_message(msg)?
            && !msg.contains_key("parts")
            && msg.contains_key("content")
            && Self::has_aiv5_core_message_characteristics(msg)?)
    }

    /// `getRole`: `tool` displays as an assistant turn.
    pub fn get_role(message: &Map<String, Value>) -> Detect<&'static str> {
        match message.get("role").and_then(Value::as_str) {
            Some("assistant" | "tool") => Ok("assistant"),
            Some("user") => Ok("user"),
            Some("system") => Ok("system"),
            other => Err(format!("BUG: add handling for message role {other:?}")),
        }
    }
}
