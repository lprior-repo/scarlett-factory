mod characteristics;

use serde_json::{Map, Value};

pub type Detect<T> = Result<T, String>;

pub struct TypeDetector;

fn truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(flag)) => *flag,
        Some(Value::Number(number)) => number.as_f64() != Some(0.0),
        Some(Value::String(text)) => !text.is_empty(),
        Some(_) => true,
    }
}

fn has(value: &Value, key: &str) -> Detect<bool> {
    match value {
        Value::Object(_) | Value::Array(_) => Ok(has_key(value, key)),
        other => Err(format!("TypeError: cannot use 'in' operator on {other}")),
    }
}

fn has_key(value: &Value, key: &str) -> bool {
    matches!(value, Value::Object(map) if map.contains_key(key))
}

fn part_type(part: &Value) -> Option<&str> {
    part.get("type").and_then(Value::as_str)
}

impl TypeDetector {
    pub fn is_scarlett_db_message(msg: &Map<String, Value>) -> Detect<bool> {
        let content = match msg.get("content") {
            Some(content) if truthy(Some(content)) => content,
            _ => return Ok(false),
        };
        if matches!(content, Value::Array(_) | Value::String(_)) {
            return Ok(false);
        }
        Ok(has(content, "format")? && content.get("format").and_then(Value::as_f64) == Some(2.0))
    }

    pub fn is_scarlett_message_v1(msg: &Map<String, Value>) -> Detect<bool> {
        Ok(!Self::is_scarlett_db_message(msg)?
            && (msg.contains_key("threadId") || msg.contains_key("resourceId")))
    }

    pub fn is_scarlett_message(msg: &Map<String, Value>) -> Detect<bool> {
        Ok(Self::is_scarlett_db_message(msg)? || Self::is_scarlett_message_v1(msg)?)
    }

    pub fn is_aiv4_ui_message(msg: &Map<String, Value>) -> Detect<bool> {
        Ok(!Self::is_scarlett_message(msg)?
            && !Self::is_aiv4_core_message(msg)?
            && msg.contains_key("parts")
            && !Self::has_aiv5_ui_message_characteristics(msg)?)
    }

    pub fn is_aiv6_ui_message(msg: &Map<String, Value>) -> Detect<bool> {
        Ok(!Self::is_scarlett_message(msg)?
            && !Self::is_aiv4_core_message(msg)?
            && msg.contains_key("parts")
            && Self::has_aiv6_ui_message_characteristics(msg)?)
    }

    pub fn is_aiv5_ui_message(msg: &Map<String, Value>) -> Detect<bool> {
        Ok(!Self::is_scarlett_message(msg)?
            && !Self::is_aiv6_ui_message(msg)?
            && !Self::is_aiv5_core_message(msg)?
            && msg.contains_key("parts")
            && Self::has_aiv5_ui_message_characteristics(msg)?)
    }

    pub fn is_aiv4_core_message(msg: &Map<String, Value>) -> Detect<bool> {
        Ok(!Self::is_scarlett_message(msg)?
            && !msg.contains_key("parts")
            && msg.contains_key("content")
            && !Self::has_aiv5_core_message_characteristics(msg)?)
    }

    pub fn is_aiv6_core_message(msg: &Map<String, Value>) -> Detect<bool> {
        Ok(!Self::is_scarlett_message(msg)?
            && !msg.contains_key("parts")
            && msg.contains_key("content")
            && Self::has_aiv6_core_message_characteristics(msg)?)
    }

    pub fn is_aiv5_core_message(msg: &Map<String, Value>) -> Detect<bool> {
        Ok(!Self::is_scarlett_message(msg)?
            && !Self::is_aiv6_core_message(msg)?
            && !msg.contains_key("parts")
            && msg.contains_key("content")
            && Self::has_aiv5_core_message_characteristics(msg)?)
    }

    pub fn get_role(message: &Map<String, Value>) -> Detect<&'static str> {
        match message.get("role").and_then(Value::as_str) {
            Some("assistant" | "tool") => Ok("assistant"),
            Some("user") => Ok("user"),
            Some("system") => Ok("system"),
            other => Err(format!("BUG: add handling for message role {other:?}")),
        }
    }
}
