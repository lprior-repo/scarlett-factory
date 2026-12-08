//! The few JavaScript value semantics the start coordinator leans on:
//! truthiness, `undefined` (an absent key) versus `null`, and string coercion.

use serde_json::{Map, Value};

static NULL: Value = Value::Null;

/// JavaScript truthiness of a JSON value.
pub fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|x| x != 0.0),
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
        Value::Number(n) => n.as_f64().map_or_else(|| n.to_string(), number_string),
        other => other.to_string(),
    }
}

/// JavaScript `Number::toString` for a finite number.
fn number_string(x: f64) -> String {
    if x == 0.0 {
        return "0".to_string();
    }
    let sign = if x < 0.0 { "-" } else { "" };
    let sci = format!("{:e}", x.abs());
    let (mantissa, exp) = sci.split_once('e').unwrap_or((sci.as_str(), "0"));
    let digits: String = mantissa.chars().filter(|c| *c != '.').collect();
    let k = i32::try_from(digits.len()).unwrap_or(0);
    let n = exp.parse::<i32>().unwrap_or(0) + 1;
    let body = if k <= n && n <= 21 {
        format!(
            "{digits}{}",
            "0".repeat(usize::try_from(n - k).unwrap_or(0))
        )
    } else if 0 < n && n <= 21 {
        let at = usize::try_from(n).unwrap_or(0);
        let (whole, fraction) = digits.split_at_checked(at).unwrap_or((&digits, ""));
        format!("{whole}.{fraction}")
    } else if -6 < n && n <= 0 {
        format!("0.{}{digits}", "0".repeat(usize::try_from(-n).unwrap_or(0)))
    } else {
        let e = n - 1;
        let sign_e = if e < 0 { "-" } else { "+" };
        let (head, tail) = digits.split_at_checked(1).unwrap_or((&digits, ""));
        let dot = if tail.is_empty() { "" } else { "." };
        format!("{head}{dot}{tail}e{sign_e}{}", e.abs())
    };
    format!("{sign}{body}")
}

/// V8's message for calling `method` on `value` (named `expr` in the source).
pub fn not_a_function(value: &Value, expr: &str, method: &str) -> String {
    if value.is_null() {
        format!("Cannot read properties of null (reading '{method}')")
    } else {
        format!("{expr}.{method} is not a function")
    }
}
