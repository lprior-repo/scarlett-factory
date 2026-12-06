//! Encode portable workflow JSON without emitting PostgreSQL's unsupported NUL escape.

use serde::Serialize;
use serde_json::{Map, Value};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum WorkflowJsonError {
    #[error("workflow JSON could not be encoded")]
    Encode(#[from] serde_json::Error),
    #[error("workflow JSON keys collide after PostgreSQL normalization: {0}")]
    NormalizedKeyCollision(String),
}

pub(crate) fn encode_pg_json<T: Serialize + ?Sized>(
    value: &T,
) -> Result<String, WorkflowJsonError> {
    let encoded = serde_json::to_string(value)?;
    if !encoded.contains("\\u0000") {
        return Ok(encoded);
    }
    let mut value = serde_json::from_str(&encoded)?;
    repair(&mut value)?;
    Ok(serde_json::to_string(&value)?)
}

fn repair(value: &mut Value) -> Result<(), WorkflowJsonError> {
    match value {
        Value::String(value) => value.retain(|character| character != '\0'),
        Value::Array(items) => items.iter_mut().try_for_each(repair)?,
        Value::Object(fields) => {
            if fields.keys().any(|key| key.contains('\0')) {
                let mut repaired = Map::with_capacity(fields.len());
                for (mut key, value) in std::mem::take(fields) {
                    key.retain(|character| character != '\0');
                    if repaired.contains_key(&key) {
                        return Err(WorkflowJsonError::NormalizedKeyCollision(key));
                    }
                    repaired.insert(key, value);
                }
                *fields = repaired;
            }
            fields.values_mut().try_for_each(repair)?;
        }
        _ => {}
    }
    Ok(())
}
