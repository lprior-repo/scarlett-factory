//! JavaScript value semantics the models.dev and Netlify gateway transforms depend on.

use crate::js_json::{CodePoint, JsStr, concat_js, js_string_from_unit};
use serde_json::Value;

/// JavaScript `ToBoolean` for an optional JSON value; `None` is `undefined`.
pub fn truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(flag)) => *flag,
        Some(Value::Number(number)) => number.as_f64().is_some_and(|n| n != 0.0),
        Some(Value::String(text)) => !text.is_empty(),
        Some(Value::Array(_) | Value::Object(_)) => true,
    }
}

/// JavaScript `ToNumber` for the shapes a `length` lookup can produce.
pub fn to_number(value: &Value) -> f64 {
    match value {
        Value::Null => 0.0,
        Value::Bool(flag) => f64::from(u8::from(*flag)),
        Value::Number(number) => number.as_f64().unwrap_or(f64::NAN),
        Value::String(text) => {
            let trimmed = text.trim();
            if trimmed.is_empty() {
                0.0
            } else {
                trimmed.parse::<f64>().unwrap_or(f64::NAN)
            }
        }
        Value::Array(_) | Value::Object(_) => f64::NAN,
    }
}

/// JavaScript `value.length`; `None` is `undefined` (no length property).
pub fn js_length(value: &Value) -> Option<f64> {
    match value {
        Value::Array(items) => Some(items.len() as f64),
        Value::String(text) => Some(JsStr::new(text).utf16_len() as f64),
        Value::Object(map) => map.get("length").map(to_number),
        Value::Null | Value::Bool(_) | Value::Number(_) => None,
    }
}

/// JavaScript template-literal `ToString`. Arrays join their elements with `,` (`null` elements become empty),
/// and plain objects print as `[object Object]`.
pub fn js_string(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Number(number) => ryu_js::Buffer::new()
            .format(number.as_f64().unwrap_or(f64::NAN))
            .to_owned(),
        Value::Bool(flag) => flag.to_string(),
        Value::Null => "null".to_owned(),
        Value::Array(items) => items
            .iter()
            .map(|item| {
                if item.is_null() {
                    String::new()
                } else {
                    js_string(item)
                }
            })
            .collect::<Vec<_>>()
            .join(","),
        Value::Object(_) => "[object Object]".to_owned(),
    }
}

/// `providerId.charAt(0).toUpperCase() + providerId.slice(1)`. `charAt(0)` is one UTF-16 unit, so an astral first code
/// point is split and left unchanged; a lone surrogate and an astral character are kept as they are.
pub fn capitalize_first(text: &str) -> String {
    let Some(first) = JsStr::new(text).code_points().next() else {
        return String::new();
    };
    let head = match first {
        CodePoint::Scalar(ch) if u32::from(ch) <= 0xFFFF => ch.to_uppercase().collect::<String>(),
        CodePoint::Scalar(ch) => CodePoint::Scalar(ch).to_stored(),
        CodePoint::Lone(unit) => js_string_from_unit(unit),
    };
    // `to_stored` reproduces the bytes the first code point occupies in `text`, so the rest is the slice after it.
    let rest = &text[first.to_stored().len()..];
    concat_js([JsStr::new(&head), JsStr::new(rest)])
}
