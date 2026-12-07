//! `normalizeFactoryRuleJsonValue` and `sanitizeMetadata`: bounded JSON with sensitive keys redacted.

use serde_json::{Map, Value};

use super::fields::{Result, check_bounded, fail};
use super::js::json_text_len;
use super::patterns::{is_identifier, is_sensitive_key};
use super::vocab::{MAX_JSON_COLLECTION_SIZE, MAX_JSON_DEPTH, MAX_METADATA_JSON_LENGTH};

/// `sanitizeMetadata`: `None` when absent; otherwise a sanitized object within the size bound.
pub(super) fn sanitize_metadata(value: Option<&Value>) -> Result<Option<Value>> {
    let Some(raw) = value else {
        return Ok(None);
    };
    let sanitized = normalize(raw, 0)?;
    if !matches!(sanitized, Value::Object(_)) {
        return fail("Rule metadata must be an object.");
    }
    if json_text_len(&sanitized) > MAX_METADATA_JSON_LENGTH {
        return fail("Rule metadata is too large.");
    }
    Ok(Some(sanitized))
}

fn normalize(value: &Value, depth: u32) -> Result<Value> {
    match value {
        Value::Null | Value::Bool(_) | Value::String(_) | Value::Number(_) => Ok(value.clone()),
        _ if depth >= MAX_JSON_DEPTH => fail("Rule metadata is not bounded JSON."),
        Value::Array(items) => normalize_array(items, depth),
        Value::Object(map) => normalize_object(map, depth),
    }
}

fn normalize_array(items: &[Value], depth: u32) -> Result<Value> {
    if items.len() > MAX_JSON_COLLECTION_SIZE {
        return fail("Rule metadata contains too many entries.");
    }
    items
        .iter()
        .map(|entry| normalize(entry, depth + 1))
        .collect::<Result<Vec<_>>>()
        .map(Value::Array)
}

fn normalize_object(map: &Map<String, Value>, depth: u32) -> Result<Value> {
    if map.len() > MAX_JSON_COLLECTION_SIZE {
        return fail("Rule metadata contains too many fields.");
    }
    let mut sanitized = Map::new();
    for (key, entry) in map {
        let normalized_key = check_bounded(key, "Rule metadata key", 128, Some(is_identifier))?;
        let value = if is_sensitive_key(&normalized_key) {
            Value::from("[REDACTED]")
        } else {
            normalize(entry, depth + 1)?
        };
        sanitized.insert(normalized_key, value);
    }
    Ok(Value::Object(sanitized))
}
