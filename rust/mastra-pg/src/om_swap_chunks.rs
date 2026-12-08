//! Buffered-chunk reads for `swapBufferedToActive` (`@mastra/pg` `dist/index.js:16002-16030`).
//! The dist reads each chunk field with JS coercions; here a missing or wrongly typed field is an
//! error (`MalformedChunk`) where the dist would carry `NaN` or `undefined` into the SQL.

use std::collections::HashMap;

use serde_json::Value;

use crate::om_swap::OmSwapError;

/// `persistedChunks` (`dist/index.js:16002`): a JSON string is parsed; anything that is not an
/// array, or does not parse, is no chunks.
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

/// `messageTokens` of one chunk after the refresh by id (`refreshedWeights`, `:16016`);
/// `messageTokens ?? 0` when absent.
pub(crate) fn message_tokens_of(
    raw: &Value,
    refreshed: &HashMap<&str, f64>,
) -> Result<f64, OmSwapError> {
    let refreshed_tokens = raw
        .get("id")
        .and_then(Value::as_str)
        .and_then(|id| refreshed.get(id).copied());
    match refreshed_tokens {
        Some(tokens) => Ok(tokens),
        None => match field(raw, "messageTokens") {
            None => Ok(0.0),
            Some(value) => value.as_f64().ok_or(OmSwapError::MalformedChunk {
                field: "messageTokens",
            }),
        },
    }
}

/// The fields of one activated chunk, read the way the dist reads them (`:16033-16055`).
pub(crate) struct ChunkFacts<'a> {
    pub message_tokens: f64,
    pub token_count: f64,
    pub observations: &'a str,
    pub message_ids: Vec<&'a str>,
    pub cycle_id: Option<&'a str>,
    pub last_observed_at: Option<&'a str>,
    pub suggested_continuation: Option<&'a Value>,
    pub current_task: Option<&'a Value>,
}

pub(crate) fn chunk_facts(raw: &Value, message_tokens: f64) -> Result<ChunkFacts<'_>, OmSwapError> {
    Ok(ChunkFacts {
        message_tokens,
        token_count: required_number(raw, "tokenCount")?,
        observations: required_str(raw, "observations")?,
        message_ids: required_strs(raw, "messageIds")?,
        cycle_id: optional_str(raw, "cycleId")?,
        last_observed_at: optional_str(raw, "lastObservedAt")?,
        suggested_continuation: field(raw, "suggestedContinuation"),
        current_task: field(raw, "currentTask"),
    })
}

/// A field the dist reads with `??`: `null` and absent both count as missing.
fn field<'a>(raw: &'a Value, name: &str) -> Option<&'a Value> {
    raw.get(name).filter(|value| !value.is_null())
}

fn required_number(raw: &Value, name: &'static str) -> Result<f64, OmSwapError> {
    field(raw, name)
        .and_then(Value::as_f64)
        .ok_or(OmSwapError::MalformedChunk { field: name })
}

fn required_str<'a>(raw: &'a Value, name: &'static str) -> Result<&'a str, OmSwapError> {
    field(raw, name)
        .and_then(Value::as_str)
        .ok_or(OmSwapError::MalformedChunk { field: name })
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

/// `toPgJson` (`@mastra/pg` `dist/index.js:2890`, `repairJson` `:2871`, `repair` `sanitize-json.ts`):
/// the JSON a `jsonb` column stores. PostgreSQL rejects NUL in text, so when any string or key
/// holds one, NUL is removed everywhere and a key that then collides is an error. A Rust string
/// cannot hold a lone surrogate, so the dist's surrogate replacement has no input here.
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
    use crate::om_swap::OmSwapError;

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
