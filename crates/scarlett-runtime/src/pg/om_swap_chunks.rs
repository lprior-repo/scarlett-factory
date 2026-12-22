use std::borrow::Cow;
use std::collections::HashMap;

use serde_json::Value;

use crate::pg::om_js::{Prim, join_text};
use crate::pg::om_swap::OmSwapError;

pub(crate) fn persisted_chunks(stored: Option<Value>) -> Vec<Value> {
    let parsed = match stored {
        Some(Value::String(text)) => serde_json::from_str(&text).unwrap_or(Value::Null),
        Some(other) => other,
        None => Value::Null,
    };
    match parsed {
        Value::Array(chunks) => chunks,
        _ => Vec::new(),
    }
}

fn refreshed_of(raw: &Value, refreshed: &HashMap<&str, f64>) -> Option<f64> {
    raw.get("id")
        .and_then(Value::as_str)
        .and_then(|id| refreshed.get(id).copied())
}

pub(crate) fn message_tokens_of<'a>(raw: &'a Value, refreshed: &HashMap<&str, f64>) -> Prim<'a> {
    if let Some(tokens) = refreshed_of(raw, refreshed) {
        return Prim::Num(tokens);
    }
    match field(raw, "messageTokens") {
        None => Prim::Num(0.0),
        Some(value) => Prim::from_json(Some(value)),
    }
}

fn message_tokens_shown(raw: &Value, refreshed: &HashMap<&str, f64>) -> Value {
    if let Some(tokens) = refreshed_of(raw, refreshed) {
        return Value::from(tokens);
    }
    field(raw, "messageTokens")
        .cloned()
        .unwrap_or_else(|| Value::from(0))
}

pub(crate) struct ChunkFacts<'a> {
    pub message_tokens: Value,
    pub token_count: Prim<'a>,
    pub token_count_json: Option<&'a Value>,
    pub observations_text: Cow<'a, str>,
    pub observations_json: Option<&'a Value>,
    pub message_ids: Vec<&'a str>,
    pub cycle_id: Option<&'a str>,
    pub last_observed_at: Option<&'a str>,
    pub suggested_continuation: Option<&'a Value>,
    pub current_task: Option<&'a Value>,
}

pub(crate) fn chunk_facts<'a>(
    raw: &'a Value,
    refreshed: &HashMap<&str, f64>,
) -> Result<ChunkFacts<'a>, OmSwapError> {
    Ok(ChunkFacts {
        message_tokens: message_tokens_shown(raw, refreshed),
        token_count: Prim::from_json(raw.get("tokenCount")),
        token_count_json: raw.get("tokenCount"),
        observations_text: join_text(raw.get("observations")),
        observations_json: raw.get("observations"),
        message_ids: required_strs(raw, "messageIds")?,
        cycle_id: optional_str(raw, "cycleId")?,
        last_observed_at: optional_str(raw, "lastObservedAt")?,
        suggested_continuation: field(raw, "suggestedContinuation"),
        current_task: field(raw, "currentTask"),
    })
}

fn field<'a>(raw: &'a Value, name: &str) -> Option<&'a Value> {
    raw.get(name).filter(|value| !value.is_null())
}

fn required_strs<'a>(raw: &'a Value, name: &'static str) -> Result<Vec<&'a str>, OmSwapError> {
    field(raw, name)
        .and_then(Value::as_array)
        .ok_or(OmSwapError::MalformedChunk { field: name })?
        .iter()
        .map(|id| {
            id.as_str()
                .ok_or(OmSwapError::MalformedChunk { field: name })
        })
        .collect()
}

fn optional_str<'a>(raw: &'a Value, name: &'static str) -> Result<Option<&'a str>, OmSwapError> {
    match field(raw, name) {
        None => Ok(None),
        Some(value) => value
            .as_str()
            .map(Some)
            .ok_or(OmSwapError::MalformedChunk { field: name }),
    }
}

pub(crate) fn pg_json(chunks: &[Value]) -> Result<String, OmSwapError> {
    let encoded = if chunks.iter().any(has_nul) {
        let repaired = chunks
            .iter()
            .map(repair_json)
            .collect::<Result<Vec<Value>, OmSwapError>>()?;
        serde_json::to_string(&repaired)
    } else {
        serde_json::to_string(chunks)
    };
    encoded.map_err(|_| OmSwapError::MalformedChunk {
        field: "bufferedObservationChunks",
    })
}

fn has_nul(value: &Value) -> bool {
    match value {
        Value::String(text) => text.contains('\0'),
        Value::Array(items) => items.iter().any(has_nul),
        Value::Object(map) => map
            .iter()
            .any(|(key, entry)| key.contains('\0') || has_nul(entry)),
        _ => false,
    }
}

fn repair_json(value: &Value) -> Result<Value, OmSwapError> {
    Ok(match value {
        Value::String(text) => Value::String(text.replace('\0', "")),
        Value::Array(items) => Value::Array(
            items
                .iter()
                .map(repair_json)
                .collect::<Result<Vec<Value>, OmSwapError>>()?,
        ),
        Value::Object(map) => {
            let mut repaired = serde_json::Map::with_capacity(map.len());
            for (key, entry) in map {
                let key = key.replace('\0', "");
                if repaired.contains_key(&key) {
                    return Err(OmSwapError::KeyCollision { key });
                }
                let entry = repair_json(entry)?;
                repaired.insert(key, entry);
            }
            Value::Object(repaired)
        }
        other => other.clone(),
    })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::pg_json;
    use crate::pg::om_swap::OmSwapError;

    #[test]
    fn nul_is_removed_from_nested_strings_and_keys() {
        let chunks = [json!({"a": "x\u{0}y", "b": [{"k\u{0}": "\u{0}"}]})];
        assert_eq!(
            pg_json(&chunks).ok().as_deref(),
            Some(r#"[{"a":"xy","b":[{"k":""}]}]"#)
        );
    }

    #[test]
    fn keys_equal_after_nul_removal_are_rejected() {
        let chunks = [json!({"a\u{0}": 1, "a": 2})];
        assert!(matches!(
            pg_json(&chunks),
            Err(OmSwapError::KeyCollision { key }) if key == "a"
        ));
    }
}
