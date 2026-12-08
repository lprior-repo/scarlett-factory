//! JavaScript value semantics the store's content paths depend on: truthiness, object
//! spread into a key/value map, and `JSON.stringify` key order (array-index keys first).

use serde_json::{Map, Value};

use crate::memory_threads::MemoryThreadError;

/// JS truthiness of a JSON value: `null`, `false`, `0` and `""` are falsy.
pub(crate) fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::Number(number) => number.as_f64().is_some_and(|f| f != 0.0),
        Value::String(text) => !text.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

/// Copies the own enumerable entries of `source` into `target`, as `{...source}` does.
/// Strings spread one entry per UTF-16 unit; a non-BMP character would split into lone
/// surrogates that a Rust `String` cannot hold, so it is refused rather than approximated.
pub(crate) fn spread_into(
    target: &mut Map<String, Value>,
    source: &Value,
) -> Result<(), MemoryThreadError> {
    match source {
        Value::Object(entries) => {
            for (key, value) in entries {
                target.insert(key.clone(), value.clone());
            }
        }
        Value::Array(items) => {
            for (index, value) in items.iter().enumerate() {
                target.insert(index.to_string(), value.clone());
            }
        }
        Value::String(text) => {
            // Every char is one UTF-16 unit here: non-BMP input was rejected above.
            for (index, unit) in text.chars().enumerate() {
                if u32::from(unit) > 0xFFFF {
                    return Err(MemoryThreadError::InvalidArgument(
                        "content with a non-BMP character cannot be merged field by field".into(),
                    ));
                }
                target.insert(index.to_string(), Value::String(unit.to_string()));
            }
        }
        Value::Null | Value::Bool(_) | Value::Number(_) => {}
    }
    Ok(())
}

/// Serialises like `JSON.stringify`: integer-like keys (array indices) come first in
/// ascending order, then the remaining keys in insertion order.
pub(crate) fn js_stringify(value: &Value) -> String {
    let mut out = String::new();
    write_js(value, &mut out);
    out
}

fn write_js(value: &Value, out: &mut String) {
    match value {
        Value::Object(entries) => write_object(entries, out),
        Value::Array(items) => {
            out.push('[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                write_js(item, out);
            }
            out.push(']');
        }
        scalar => out.push_str(&scalar.to_string()),
    }
}

fn write_object(entries: &Map<String, Value>, out: &mut String) {
    let mut indexed: Vec<(u32, &String, &Value)> = Vec::new();
    let mut named: Vec<(&String, &Value)> = Vec::new();
    for (key, value) in entries {
        match array_index(key) {
            Some(index) => indexed.push((index, key, value)),
            None => named.push((key, value)),
        }
    }
    indexed.sort_by_key(|(index, _, _)| *index);
    let ordered = indexed
        .iter()
        .map(|(_, key, value)| (*key, *value))
        .chain(named);
    out.push('{');
    for (position, (key, value)) in ordered.enumerate() {
        if position > 0 {
            out.push(',');
        }
        out.push_str(&Value::String(key.clone()).to_string());
        out.push(':');
        write_js(value, out);
    }
    out.push('}');
}

/// The canonical decimal form of an array index (`0..2^32-2`), as JS treats integer keys.
fn array_index(key: &str) -> Option<u32> {
    let index: u32 = key.parse().ok()?;
    (index != u32::MAX && index.to_string() == key).then_some(index)
}
