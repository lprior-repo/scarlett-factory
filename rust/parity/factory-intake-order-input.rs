//! Validate a Factory order edit before touching the board registry or route lock.

use std::collections::HashSet;

use serde_json::Value;

use super::factory_intake_board_compile::phase_order_key;

const MAX_BOARDS: usize = 10_000;
const MAX_BOARD_KEY: usize = 128;

pub(super) struct OrderEdit<'a> {
    pub(super) board_keys: Option<Vec<&'a str>>,
    pub(super) evaluator: Option<&'static str>,
}

pub(super) fn parse(value: &Value) -> Result<OrderEdit<'_>, String> {
    let Some(object) = value.as_object() else {
        return Err(type_error("object", value));
    };
    let mut messages = Vec::new();
    let board_keys = object
        .get("boardKeys")
        .and_then(|value| parse_keys("boardKeys", value, &mut messages));
    let evaluator = match object.get("evaluator").map(Value::as_str) {
        None => None,
        Some(Some("route-list")) => Some("route-list"),
        Some(Some("intake-order")) => Some("intake-order"),
        Some(_) => {
            messages.push(
                r#"evaluator: Invalid option: expected one of "route-list"|"intake-order""#
                    .to_owned(),
            );
            None
        }
    };
    if let Some(message) = unrecognized_keys(object, &["boardKeys", "evaluator"]) {
        messages.push(message);
    }
    if !messages.is_empty() {
        return Err(messages.join("; "));
    }
    if board_keys.is_none() && evaluator.is_none() {
        return Err("Name the boardKeys, the evaluator, or both.".to_owned());
    }
    Ok(OrderEdit {
        board_keys,
        evaluator,
    })
}

pub(super) fn parse_keys<'a>(
    path: &str,
    value: &'a Value,
    messages: &mut Vec<String>,
) -> Option<Vec<&'a str>> {
    let Some(items) = value.as_array() else {
        messages.push(format!("{path}: {}", type_error("array", value)));
        return None;
    };
    let mut keys = Vec::with_capacity(items.len().min(MAX_BOARDS));
    for (index, item) in items.iter().enumerate() {
        if let Some(key) = item.as_str() {
            if key.is_empty() {
                messages.push(format!(
                    "{path}.{index}: Too small: expected string to have >=1 characters"
                ));
            } else if key.chars().take(MAX_BOARD_KEY + 1).count() > MAX_BOARD_KEY {
                messages.push(format!(
                    "{path}.{index}: Too big: expected string to have <={MAX_BOARD_KEY} characters"
                ));
            }
            keys.push(key);
        } else {
            messages.push(format!("{path}.{index}: {}", type_error("string", item)));
        }
    }
    if items.is_empty() {
        messages.push(format!(
            "{path}: Too small: expected array to have >=1 items"
        ));
    } else if items.len() > MAX_BOARDS {
        messages.push(format!(
            "{path}: Too big: expected array to have <={MAX_BOARDS} items"
        ));
    }
    if keys.len() == items.len() {
        let mut unique = HashSet::with_capacity(keys.len());
        if !keys.iter().all(|key| unique.insert(*key)) {
            messages.push(format!("{path}: Each board may appear only once."));
        }
    }
    Some(keys)
}

pub(super) fn unrecognized_keys(
    object: &serde_json::Map<String, Value>,
    allowed: &[&str],
) -> Option<String> {
    let mut extras: Vec<_> = object
        .keys()
        .filter(|key| !allowed.contains(&key.as_str()))
        .collect();
    if extras.is_empty() {
        return None;
    }
    extras.sort_by_key(|key| phase_order_key(key));
    let plural = if extras.len() == 1 { "" } else { "s" };
    let names = extras
        .into_iter()
        .map(|key| format!(r#""{key}""#))
        .collect::<Vec<_>>()
        .join(", ");
    Some(format!("Unrecognized key{plural}: {names}"))
}

pub(super) fn type_error(expected: &str, value: &Value) -> String {
    let kind = match value {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    };
    format!("Invalid input: expected {expected}, received {kind}")
}
