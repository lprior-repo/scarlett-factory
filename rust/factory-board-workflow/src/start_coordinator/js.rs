//! The few JavaScript value semantics the start coordinator leans on:
//! truthiness, `undefined` (an absent key) versus `null`, and string coercion.

use serde_json::{Map, Value};

static NULL: Value = Value::Null;

/// JavaScript truthiness of a JSON value.
pub fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|x| x != 0.0 && !x.is_nan()),
        Value::String(s) => !s.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

/// `value.key`, with an absent key reading as `null` (both are nullish).
pub fn get<'a>(value: &'a Value, key: &str) -> &'a Value {
    value.get(key).unwrap_or(&NULL)
}

/// `value.a.b.c` through optional chaining: any missing step reads as `null`.
pub fn path<'a>(value: &'a Value, keys: &[&str]) -> &'a Value {
    keys.iter().fold(value, |at, key| get(at, key))
}

/// The key as an own property, cloned: `None` when the key is absent
/// (`undefined`), `Some(Null)` when it is explicitly `null`.
pub fn field(value: &Value, key: &str) -> Option<Value> {
    value.get(key).cloned()
}

/// `null` and an absent key are both nullish (`??` falls through them).
pub fn nullish(value: &Value) -> bool {
    value.is_null()
}

/// The string inside a string value, `""` for anything else.
pub fn str_of(value: &Value) -> &str {
    value.as_str().unwrap_or("")
}

/// An object literal: `None` entries are `undefined` and drop out, as they do in `JSON.stringify`.
pub fn object(pairs: Vec<(&str, Option<Value>)>) -> Value {
    let mut map = Map::new();
    for (key, value) in pairs {
        if let Some(value) = value {
            map.insert(key.to_string(), value);
        }
    }
    Value::Object(map)
}

/// JavaScript `String(value)` for the JSON shapes that reach it.
pub fn to_js_string(value: &Value) -> String {
    match value {
        Value::Null => "null".to_string(),
        Value::String(s) => s.clone(),
        Value::Array(items) => items
            .iter()
            .map(|item| {
                if item.is_null() {
                    String::new()
                } else {
                    to_js_string(item)
                }
            })
            .collect::<Vec<_>>()
            .join(","),
        Value::Object(_) => "[object Object]".to_string(),
        other => other.to_string(),
    }
}
