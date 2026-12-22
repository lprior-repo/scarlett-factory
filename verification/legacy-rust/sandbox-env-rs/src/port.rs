#![forbid(unsafe_code)]

use std::cell::RefCell;
use std::collections::HashMap;

use serde_json::{Value, json};

use crate::js;

thread_local! {
    static APPLIED_BY_SANDBOX: RefCell<HashMap<Value, Value>> = RefCell::new(HashMap::new());
}

const MARKER_KEYS: [&str; 4] = ["$undefined", "$num", "$bigint", "$date"];

fn marker<'value>(value: &'value Value, key: &str) -> Option<&'value Value> {
    value
        .as_object()
        .filter(|object| object.len() == 1)
        .and_then(|object| object.get(key))
}

fn is_js_space(c: char) -> bool {
    matches!(
        c,
        '\t' | '\n' | '\u{0B}' | '\u{0C}' | '\r' | ' ' | '\u{a0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200a}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{202f}'
                | '\u{205f}'
                | '\u{3000}'
                | '\u{feff}'
    )
}

fn is_js_falsy(value: &Value) -> bool {
    if js::is_undefined(value) {
        return true;
    }
    if let Some(digits) = marker(value, "$bigint").and_then(Value::as_str) {
        return digits == "0";
    }
    match value {
        Value::Null => true,
        Value::Bool(flag) => !*flag,
        Value::String(text) => text.is_empty(),
        other => js::as_number(other).is_some_and(|number| number == 0.0 || number.is_nan()),
    }
}

fn object_values(env: &Value) -> Vec<Value> {
    match env {
        Value::Object(map) => {
            if let Some(inner) = marker(env, "$object").and_then(Value::as_object) {
                return object_values(&Value::Object(inner.clone()));
            }
            if let Some(units) = js::string_units(env) {
                let text = String::from_utf16_lossy(&units);
                return text.chars().map(|c| Value::String(c.to_string())).collect();
            }
            if let Some(entries) = marker(env, "$map").and_then(Value::as_array) {
                return entries
                    .iter()
                    .filter_map(|entry| entry.as_array().and_then(|pair| pair.get(1).cloned()))
                    .collect();
            }
            if let Some(items) = marker(env, "$set").and_then(Value::as_array) {
                return items.clone();
            }
            if let Some(bytes) = marker(env, "$bytes")
                .or_else(|| marker(env, "$buffer"))
                .and_then(Value::as_array)
            {
                return bytes.clone();
            }
            if MARKER_KEYS.iter().any(|key| marker(env, key).is_some()) {
                return Vec::new();
            }
            map.values().cloned().collect()
        }
        Value::Array(items) => items.clone(),
        Value::String(text) => text.chars().map(|c| Value::String(c.to_string())).collect(),
        _ => Vec::new(),
    }
}

fn pattern_string(value: &Value) -> Result<String, String> {
    js::string_units(value)
        .map(|units| String::from_utf16_lossy(&units))
        .ok_or_else(|| "TypeError: value.trim is not a function".to_string())
}

fn push_pattern(patterns: &mut Vec<String>, value: &Value) -> Result<(), String> {
    let raw = pattern_string(value)?;
    let trimmed = raw.trim_matches(is_js_space).to_string();
    if !patterns.contains(&raw) {
        patterns.push(raw);
    }
    if !patterns.contains(&trimmed) {
        patterns.push(trimmed);
    }
    Ok(())
}

pub fn applied_sandbox_env(sandbox: Value) -> Result<Value, String> {
    let applied = APPLIED_BY_SANDBOX.with(|store| store.borrow().get(&sandbox).cloned());
    Ok(applied.unwrap_or_else(|| json!({})))
}

pub fn mask_sandbox_env_values(text: String, env: Option<Value>) -> Result<String, String> {
    let env = match env {
        Some(env) => env,
        None => return Ok(text),
    };
    if is_js_falsy(&env) {
        return Ok(text);
    }
    let values = object_values(&env);
    let mut patterns = Vec::with_capacity(values.len() * 2);
    for value in &values {
        push_pattern(&mut patterns, value)?;
    }
    js::sort(&mut patterns, |a, b| {
        b.encode_utf16().count() as f64 - a.encode_utf16().count() as f64
    });
    let mut masked = text;
    for pattern in &patterns {
        if pattern.is_empty() {
            continue;
        }
        masked = masked.replace(pattern, "***");
    }
    Ok(masked)
}
