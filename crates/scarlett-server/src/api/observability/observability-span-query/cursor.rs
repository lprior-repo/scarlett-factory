use super::SpanQueryRequest;
use super::planner::{Planned, PlannedValue, parse_offset_datetime, to_iso_ms};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

const BINDING_HEX_LEN: usize = 64;
const IDENTITY_MAX_BYTES: usize = 512;

pub(super) enum CursorError {
    Malformed,
    Conflict,
}

pub(super) struct Cursor {
    pub organization_id: Option<String>,
    pub resource_id: Option<String>,
    pub trace_id: String,
    pub span_id: String,
    pub sort_value: Option<PlannedValue>,
}

pub(super) fn decode_cursor(
    after: &str,
    binding: &str,
    order_field: &str,
    org: &str,
) -> Result<Option<Cursor>, CursorError> {
    if !after
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return Err(CursorError::Malformed);
    }
    let cleaned: String = after
        .chars()
        .map(|c| match c {
            '-' => '+',
            '_' => '/',
            c => c,
        })
        .collect();
    let padded = match cleaned.len() % 4 {
        0 => cleaned,
        2 => format!("{cleaned}=="),
        3 => format!("{cleaned}="),
        _ => return Err(CursorError::Malformed),
    };
    let bytes = STANDARD
        .decode(padded.as_bytes())
        .map_err(|_| CursorError::Malformed)?;
    let parsed: Value = serde_json::from_slice(&bytes).map_err(|_| CursorError::Malformed)?;
    let envelope = parsed.as_object().ok_or(CursorError::Malformed)?;
    if envelope.len() != 4 {
        return Err(CursorError::Malformed);
    }
    if envelope.get("version").and_then(Value::as_i64) != Some(1) {
        return Err(CursorError::Malformed);
    }
    if envelope.get("result").and_then(Value::as_str) != Some("spans") {
        return Err(CursorError::Malformed);
    }
    let envelope_binding = envelope.get("binding").and_then(Value::as_str);
    let envelope_binding = match envelope_binding {
        Some(text)
            if text.len() == BINDING_HEX_LEN
                && text
                    .chars()
                    .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()) =>
        {
            text.to_owned()
        }
        _ => return Err(CursorError::Malformed),
    };
    let values = envelope
        .get("values")
        .and_then(Value::as_object)
        .ok_or(CursorError::Malformed)?;
    if values.len() != 5 {
        return Err(CursorError::Malformed);
    }
    let optional_identity = |key: &str| -> Result<Option<String>, CursorError> {
        match values.get(key) {
            None | Some(Value::Null) => Ok(None),
            Some(Value::String(text)) if !text.is_empty() && text.len() <= IDENTITY_MAX_BYTES => {
                Ok(Some(text.clone()))
            }
            _ => Err(CursorError::Malformed),
        }
    };
    let organization_id = optional_identity("organizationId")?;
    let resource_id = optional_identity("resourceId")?;
    let trace_id = values
        .get("traceId")
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty() && text.len() <= IDENTITY_MAX_BYTES)
        .ok_or(CursorError::Malformed)?
        .to_owned();
    let span_id = values
        .get("spanId")
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty() && text.len() <= IDENTITY_MAX_BYTES)
        .ok_or(CursorError::Malformed)?
        .to_owned();
    let sort_value = match values.get("sortValue") {
        None | Some(Value::Null) => None,
        Some(Value::String(text)) => match order_field {
            "model" | "provider" => Some(PlannedValue::Text(text.clone())),
            "startedAt" | "endedAt" => {
                let dt = parse_offset_datetime(text).ok_or(CursorError::Malformed)?;
                Some(PlannedValue::Timestamp(
                    dt.to_rfc3339_opts(chrono::SecondsFormat::Micros, true),
                ))
            }
            _ => return Err(CursorError::Malformed),
        },
        Some(Value::Number(number)) => {
            let value = number.as_f64().ok_or(CursorError::Malformed)?;
            match order_field {
                "durationMs" if value.is_finite() && value >= 0.0 => {
                    Some(PlannedValue::Number(value))
                }
                "timeToFirstChunkMs" | "timeToFirstTokenMs" if value.is_finite() => {
                    Some(PlannedValue::Number(value))
                }
                _ => return Err(CursorError::Malformed),
            }
        }
        Some(_) => return Err(CursorError::Malformed),
    };
    if envelope_binding != binding {
        return Err(CursorError::Conflict);
    }
    if organization_id.as_deref().unwrap_or("local") != org {
        return Err(CursorError::Conflict);
    }
    Ok(Some(Cursor {
        organization_id,
        resource_id,
        trace_id,
        span_id,
        sort_value,
    }))
}

fn json_escape_str(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 8);
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{08}' => out.push_str("\\b"),
            '\u{0c}' => out.push_str("\\f"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

fn stable_stringify(value: &Value) -> String {
    match value {
        Value::Null => "null".to_owned(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => n.to_string(),
        Value::String(s) => format!("\"{}\"", json_escape_str(s)),
        Value::Array(items) => {
            let inner: Vec<String> = items.iter().map(stable_stringify).collect();
            format!("[{}]", inner.join(","))
        }
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            let parts: Vec<String> = keys
                .iter()
                .map(|key| {
                    format!(
                        "\"{}\":{}",
                        json_escape_str(key),
                        stable_stringify(&map[*key])
                    )
                })
                .collect();
            format!("{{{}}}", parts.join(","))
        }
    }
}

fn sha256_hex(input: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(input.as_bytes());
    let digest = hasher.finalize();
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

pub(super) fn build_binding(
    request: &SpanQueryRequest,
    planned: Option<&Planned>,
    scope: &super::super::observability_scope::ObservabilityScope,
) -> String {
    let mut map = serde_json::Map::new();
    map.insert("authorization".to_owned(), json!({}));
    map.insert(
        "orderBy".to_owned(),
        json!([{"direction": request.order_direction, "field": request.order_field}]),
    );
    map.insert("result".to_owned(), json!("spans"));
    map.insert(
        "scope".to_owned(),
        json!({"organizationId": scope.organization_id(), "userId": scope.user_id(), "projectId": scope.project_id()}),
    );
    map.insert(
        "timeRange".to_owned(),
        json!({"from": to_iso_ms(request.from_dt), "to": to_iso_ms(request.to_dt)}),
    );
    map.insert("version".to_owned(), json!(1));
    if let Some(planned) = planned {
        map.insert("where".to_owned(), planned.to_binding_json());
    }
    sha256_hex(&stable_stringify(&Value::Object(map)))
}

#[cfg(test)]
#[path = "cursor_binding_tests.rs"]
mod binding_tests;
