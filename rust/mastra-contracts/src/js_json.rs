//! JSON.stringify for plain JSON values at the Mastra wire boundary.

use serde_json::{Map, Value};

/// `Object.entries` order: canonical array-index keys ascending, then the remaining keys in insertion order.
pub fn ordered_entries(map: &Map<String, Value>) -> Vec<(&String, &Value)> {
    let mut indices: Vec<_> = map
        .iter()
        .filter_map(|(key, value)| array_index(key).map(|index| (index, key, value)))
        .collect();
    indices.sort_unstable_by_key(|&(index, _, _)| index);
    indices
        .into_iter()
        .map(|(_, key, value)| (key, value))
        .chain(map.iter().filter(|(key, _)| array_index(key).is_none()))
        .collect()
}

/// `Array.prototype.sort()` on strings: UTF-16 code unit order.
pub fn sort_js_strings(values: &mut [String]) {
    values.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
}

/// Writes an object with canonical array-index keys first, then ordinary insertion order.
pub fn write_js_object(map: &Map<String, Value>, out: &mut String) {
    out.push('{');
    for (index, (key, value)) in ordered_entries(map).into_iter().enumerate() {
        if index > 0 {
            out.push(',');
        }
        write_js_string(key, out);
        out.push(':');
        write_js_value(value, out);
    }
    out.push('}');
}

fn array_index(key: &str) -> Option<u32> {
    let first = *key.as_bytes().first()?;
    if key == "0" {
        return Some(0);
    }
    if !matches!(first, b'1'..=b'9') || key.len() > 10 {
        return None;
    }
    key.parse().ok().filter(|index| *index != u32::MAX)
}

/// Appends the JavaScript serialization of a deserialized, depth-bounded JSON value.
pub fn write_js_value(value: &Value, out: &mut String) {
    match value {
        Value::Null => out.push_str("null"),
        Value::Bool(flag) => out.push_str(if *flag { "true" } else { "false" }),
        Value::Number(number) => match number.as_f64().filter(|value| value.is_finite()) {
            Some(value) => out.push_str(ryu_js::Buffer::new().format_finite(value)),
            None => out.push_str("null"),
        },
        Value::String(text) => write_js_string(text, out),
        Value::Array(items) => {
            out.push('[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                write_js_value(item, out);
            }
            out.push(']');
        }
        Value::Object(map) => write_js_object(map, out),
    }
}

/// Appends a JSON string, with the same control-character escapes as JavaScript.
pub fn write_js_string(text: &str, out: &mut String) {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    out.push('"');
    for ch in text.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            ch if ch < ' ' => {
                let byte = ch as usize;
                out.push_str("\\u00");
                out.push(char::from(HEX[byte >> 4]));
                out.push(char::from(HEX[byte & 0xf]));
            }
            ch => out.push(ch),
        }
    }
    out.push('"');
}
