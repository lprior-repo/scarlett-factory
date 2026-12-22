//! Read-side preview trim/fill pinned to Scarlett preview-compat semantics.
//!
//! Mirrors the production pipeline: a stored preview column is trimmed (empty to
//! null, no length cap); a missing preview is built from the payload column via
//! `previewOf` (string truncate, message-list last-user else last-non-system,
//! object `signalText`/`textField`, compact-JSON fallback), capped at
//! `PREVIEW_MAX_LENGTH` UTF-16 units with a high-surrogate-safe cut plus `…`.
//!
//! Citations: pg/dist/index.js readPreview 18857-18868, fillMissingTracePreviews
//! 21963-21976; core/dist/constants-CFWgIaqA.js previewOf/buildPreview 873-889,
//! extractMessages 809-813, textFromContent 815-827, signalText 829-838,
//! lastMessageText 840-848, textField 849-855; core/dist/observability-D7RNOAPx.js
//! PREVIEW_MAX_LENGTH 1035, truncatePreview 1036-1042.
use super::super::factory_js_text::{json_stringify, json_value};
use super::js_trim;
use serde_json::{Map, Value};

/// Preview cap pinned to Scarlett `PREVIEW_MAX_LENGTH` (observability-D7RNOAPx.js:1035).
const PREVIEW_MAX_LENGTH: usize = 100;
const PREVIEW_ELLIPSIS: char = '\u{2026}';

/// Pins Scarlett `truncatePreview` (observability-D7RNOAPx.js:1036-1042): trim, empty to null,
/// cap at `max` UTF-16 code units with a high-surrogate-safe cut plus `…`.
pub(super) fn truncate_preview(text: &str, max: usize) -> Option<String> {
    let trimmed = js_trim(text);
    if trimmed.is_empty() {
        return None;
    }
    let mut units = 0;
    for (index, character) in trimmed.char_indices() {
        units += character.len_utf16();
        if units > max {
            return Some(format!("{}{PREVIEW_ELLIPSIS}", &trimmed[..index]));
        }
    }
    Some(trimmed.to_owned())
}

fn is_message(value: &Value) -> bool {
    value.is_object() && value.get("role").and_then(Value::as_str).is_some()
}

/// Pins Scarlett `textFromContent` (constants-CFWgIaqA.js:815-827).
fn text_from_content(content: &Value) -> String {
    match content {
        Value::String(s) => s.clone(),
        Value::Array(parts) => {
            let joined: Vec<String> = parts
                .iter()
                .map(|part| match part {
                    Value::String(s) => s.clone(),
                    Value::Object(map)
                        if map.get("type").and_then(Value::as_str) == Some("text") =>
                    {
                        map.get("text")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_owned()
                    }
                    _ => String::new(),
                })
                .filter(|part| !part.is_empty())
                .collect();
            joined.join(" ")
        }
        _ => String::new(),
    }
}

/// Pins Scarlett `extractMessages` (constants-CFWgIaqA.js:809-813).
fn extract_messages(value: &Value) -> Option<&Vec<Value>> {
    let list = match value {
        Value::Object(map) if map.contains_key("messages") => &map["messages"],
        other => other,
    };
    match list {
        Value::Array(list) if list.iter().any(is_message) => Some(list),
        _ => None,
    }
}

/// Pins Scarlett `lastMessageText` (constants-CFWgIaqA.js:840-848).
fn last_message_text(messages: &[Value], accept: impl Fn(&str) -> bool) -> Option<String> {
    for message in messages.iter().rev() {
        if !is_message(message) {
            continue;
        }
        let role = message.get("role").and_then(Value::as_str)?;
        if !accept(role) {
            continue;
        }
        let text = text_from_content(message.get("content").unwrap_or(&Value::Null));
        let trimmed = js_trim(&text);
        if !trimmed.is_empty() {
            return Some(trimmed.to_owned());
        }
    }
    None
}

/// Pins Scarlett `signalText` (constants-CFWgIaqA.js:829-838).
fn signal_text(value: &Value) -> Option<String> {
    let map = value.as_object()?;
    if map.get("__isCreatedSignal").and_then(Value::as_bool) != Some(true) {
        return None;
    }
    if !map.contains_key("contents") {
        return None;
    }
    let content = text_from_content(&map["contents"]);
    let text = js_trim(&content);
    let signal_type = map.get("type").and_then(Value::as_str);
    if signal_type == Some("user") || signal_type == Some("user-message") {
        return (!text.is_empty()).then(|| text.to_owned());
    }
    let tag_name = map.get("tagName").and_then(Value::as_str);
    let label = if tag_name == Some("skill") {
        map.get("attributes")
            .and_then(|attributes| attributes.get("name"))
            .and_then(Value::as_str)
            .map(|name| format!("Skill {name}"))
    } else {
        None
    };
    let label = label.or_else(|| tag_name.map(str::to_owned)).or_else(|| {
        signal_type
            .map(str::to_owned)
            .or_else(|| Some("signal".to_owned()))
    })?;
    if text.is_empty() {
        Some(label)
    } else {
        Some(format!("{label}: {text}"))
    }
}

/// Pins Scarlett `textField` (constants-CFWgIaqA.js:849-855).
fn text_field(value: &Value) -> Option<String> {
    for key in ["text", "message"] {
        if let Some(field) = value.get(key).and_then(Value::as_str) {
            if !js_trim(field).is_empty() {
                return Some(field.to_owned());
            }
        }
    }
    None
}

/// Pins Scarlett `previewOf`/`buildPreview` (constants-CFWgIaqA.js:873-889).
pub(super) fn build_preview(payload: &Value) -> Option<String> {
    if payload.is_null() {
        return None;
    }
    if let Some(text) = payload.as_str() {
        return truncate_preview(text, PREVIEW_MAX_LENGTH);
    }
    if let Some(messages) = extract_messages(payload) {
        let text = last_message_text(messages, |role| role == "user")
            .or_else(|| last_message_text(messages, |role| role != "system"));
        return text.and_then(|text| truncate_preview(&text, PREVIEW_MAX_LENGTH));
    }
    if payload.is_object() {
        if let Some(text) = signal_text(payload).or_else(|| text_field(payload)) {
            return truncate_preview(&text, PREVIEW_MAX_LENGTH);
        }
    }
    let json = serde_json::to_vec(payload).ok()?;
    let value = json_value(&json).ok()?;
    truncate_preview(&json_stringify(&value), PREVIEW_MAX_LENGTH)
}

/// Pins Scarlett `readPreview` supplied-then-fill semantics for trace rows
/// (pg/dist/index.js:18857-18868): a stored preview is trimmed (empty to null, no cap);
/// a missing preview is built from the payload column.
pub(in crate::units) fn read_preview(raw: Option<&Value>, payload: &Value) -> Value {
    if let Some(raw) = raw.and_then(Value::as_str) {
        let trimmed = js_trim(raw);
        return if trimmed.is_empty() {
            Value::Null
        } else {
            Value::String(trimmed.to_owned())
        };
    }
    match build_preview(payload) {
        Some(text) if !text.is_empty() => Value::String(text),
        _ => Value::Null,
    }
}

pub(super) fn fill_previews(trace: &mut Map<String, Value>) {
    for (key, raw, payload) in [
        ("inputPreview", "_inputRaw", "_inputPayload"),
        ("outputPreview", "_outputRaw", "_outputPayload"),
        ("errorPreview", "_errorRaw", "_errorPayload"),
    ] {
        let raw_value = trace.remove(raw);
        let payload_value = trace.remove(payload).unwrap_or(Value::Null);
        trace.insert(
            key.to_owned(),
            read_preview(raw_value.as_ref(), &payload_value),
        );
    }
}
