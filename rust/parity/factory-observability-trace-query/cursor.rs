//! Keyset cursor envelope encode/decode and stable material hashing.
//!
//! Pins the pg `decodeTraceQueryCursor` envelope contract (pg/dist/index.js
//! 21977-22004) and the keyset encode (index.js:22079-22103): a versioned
//! envelope carrying the sha256 binding over the normalized selection plus the
//! opaque sort value and trace id. The binding makes a cursor from one selection
//! conflict on any other.
use super::{Rejection, parse_offset};
use base64::{
    Engine as _,
    engine::general_purpose::{URL_SAFE, URL_SAFE_NO_PAD},
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

/// Deterministic canonicalization for the cursor binding: object keys sorted,
/// compact separators, JS-style string escaping so the sha256 matches the
/// dashboard's stable stringify over the same material.
pub(super) fn stable_stringify(value: &Value) -> String {
    match value {
        Value::Null => "null".to_owned(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => n.to_string(),
        Value::String(s) => format!("\"{}\"", js_escape(s)),
        Value::Array(items) => {
            let parts: Vec<String> = items.iter().map(stable_stringify).collect();
            format!("[{}]", parts.join(","))
        }
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            let parts: Vec<String> = keys
                .iter()
                .map(|k| format!("\"{}\":{}", js_escape(k), stable_stringify(&map[*k])))
                .collect();
            format!("{{{}}}", parts.join(","))
        }
    }
}

fn js_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{08}' => out.push_str("\\b"),
            '\u{0C}' => out.push_str("\\f"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

pub(super) fn sha256_hex(input: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(input.as_bytes());
    format!("{:x}", hasher.finalize())
}

pub(super) enum CursorKind {
    Traces { sort_value: Value, trace_id: String },
    Groups { thread_id: String },
}

pub(super) fn encode_cursor(binding: &str, sort_value: Value, trace_id: &str) -> String {
    let envelope = json!({
        "version": 1,
        "binding": binding,
        "values": {"result": "traces", "sortValue": sort_value, "traceId": trace_id},
    });
    URL_SAFE_NO_PAD.encode(envelope.to_string().as_bytes())
}

pub(super) fn encode_group_cursor(binding: &str, thread_id: &str) -> String {
    let envelope = json!({
        "version": 1,
        "binding": binding,
        "values": {"result": "groups", "threadId": thread_id},
    });
    URL_SAFE_NO_PAD.encode(envelope.to_string().as_bytes())
}

pub(super) fn decode_cursor(
    raw: &str,
    binding: &str,
    expected: &str,
) -> Result<CursorKind, Rejection> {
    let bytes = decode_base64url_lenient(raw).ok_or(Rejection::CursorMalformed)?;
    let value: Value = serde_json::from_slice(&bytes).map_err(|_| Rejection::CursorMalformed)?;
    let root = value.as_object().ok_or(Rejection::CursorMalformed)?;
    let mut keys: Vec<&str> = root.keys().map(String::as_str).collect();
    keys.sort();
    if keys != ["binding", "values", "version"] {
        return Err(Rejection::CursorMalformed);
    }
    if root.get("version").and_then(Value::as_i64) != Some(1) {
        return Err(Rejection::CursorMalformed);
    }
    let envelope_binding = root
        .get("binding")
        .and_then(Value::as_str)
        .ok_or(Rejection::CursorMalformed)?;
    if envelope_binding.len() != 64 {
        return Err(Rejection::CursorMalformed);
    }
    let values = root
        .get("values")
        .and_then(Value::as_object)
        .ok_or(Rejection::CursorMalformed)?;
    let result = values
        .get("result")
        .and_then(Value::as_str)
        .ok_or(Rejection::CursorMalformed)?;
    let mut vkeys: Vec<&str> = values.keys().map(String::as_str).collect();
    vkeys.sort();
    match result {
        "traces" => {
            if vkeys != ["result", "sortValue", "traceId"] {
                return Err(Rejection::CursorMalformed);
            }
            let sort_value = values
                .get("sortValue")
                .cloned()
                .ok_or(Rejection::CursorMalformed)?;
            let valid_sort = sort_value.is_null()
                || sort_value.is_number()
                || sort_value.as_str().and_then(parse_offset).is_some();
            if !valid_sort {
                return Err(Rejection::CursorMalformed);
            }
            let trace_id = values
                .get("traceId")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .ok_or(Rejection::CursorMalformed)?;
            if envelope_binding != binding || result != expected {
                return Err(Rejection::CursorConflict);
            }
            Ok(CursorKind::Traces {
                sort_value,
                trace_id: trace_id.to_owned(),
            })
        }
        "groups" | "threads" => {
            if vkeys != ["result", "threadId"] {
                return Err(Rejection::CursorMalformed);
            }
            let thread_id = values
                .get("threadId")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .ok_or(Rejection::CursorMalformed)?;
            if envelope_binding != binding || result != expected {
                return Err(Rejection::CursorConflict);
            }
            Ok(CursorKind::Groups {
                thread_id: thread_id.to_owned(),
            })
        }
        _ => Err(Rejection::CursorMalformed),
    }
}

pub(super) fn decode_base64url_lenient(raw: &str) -> Option<Vec<u8>> {
    let mut cleaned = String::with_capacity(raw.len());
    for c in raw.chars() {
        match c {
            'A'..='Z' | 'a'..='z' | '0'..='9' | '-' | '_' | '+' | '/' | '=' => cleaned.push(c),
            _ => {}
        }
    }
    let mut body = cleaned.trim_end_matches('=').to_string();
    if body.len() % 4 == 1 {
        body.pop();
    }
    let rem = body.len() % 4;
    if rem != 0 {
        for _ in 0..(4 - rem) {
            body.push('=');
        }
    }
    URL_SAFE.decode(body.as_bytes()).ok()
}
