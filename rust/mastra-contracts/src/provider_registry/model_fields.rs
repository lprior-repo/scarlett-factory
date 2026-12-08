//! Per-model fields of a models.dev provider (netlify-BT7R5zDf.js:53835-53990): model order, release dates,
//! deprecated/capability lists, and model-level provider overrides.

use super::TransformError;
use super::js::truthy;
use super::reasoning::parse_reasoning_options;
use crate::js_json::{ordered_entries, sort_js_strings};
use serde_json::{Map, Value, json};

/// `Object.entries(models)` with each model's info. Owned so string `models` can yield per-character entries.
pub type ModelEntries = Vec<(String, Value)>;

/// `Object.entries(models)`. Arrays yield index keys and a string yields one entry per UTF-16 unit.
/// A string with non-BMP characters would yield lone surrogates, which a Rust `String` cannot hold, so it is rejected.
pub fn model_entries(models: &Value) -> Result<ModelEntries, TransformError> {
    match models {
        Value::Object(map) => Ok(ordered_entries(map)
            .into_iter()
            .map(|(id, info)| (id.clone(), info.clone()))
            .collect()),
        Value::Array(items) => Ok(items
            .iter()
            .enumerate()
            .map(|(index, info)| (index.to_string(), info.clone()))
            .collect()),
        Value::String(text) => text
            .chars()
            .enumerate()
            .map(|(index, ch)| {
                if ch.len_utf16() != 1 {
                    return Err(TransformError(
                        "models.dev models string has non-BMP characters",
                    ));
                }
                Ok((index.to_string(), Value::String(ch.to_string())))
            })
            .collect(),
        // Only truthy `models` reach here, and `Object.entries` of a non-string scalar yields nothing.
        Value::Null | Value::Bool(_) | Value::Number(_) => Ok(Vec::new()),
    }
}

/// `Object.fromEntries` of non-empty string `release_date` values, in entry order.
pub fn release_dates(entries: &ModelEntries) -> Map<String, Value> {
    entries
        .iter()
        .filter_map(|(id, info)| {
            let date = info
                .get("release_date")?
                .as_str()
                .filter(|date| !date.is_empty())?;
            Some((id.clone(), json!(date)))
        })
        .collect()
}

/// IDs whose info satisfies `keep`, sorted in JavaScript string order.
pub fn sorted_ids(entries: &ModelEntries, keep: impl Fn(&Value) -> bool) -> Vec<String> {
    let mut ids: Vec<String> = entries
        .iter()
        .filter(|(_, info)| keep(info))
        .map(|(id, _)| id.clone())
        .collect();
    sort_js_strings(&mut ids);
    ids
}

/// `status === "deprecated"`.
pub fn is_deprecated(info: &Value) -> bool {
    info.get("status").and_then(Value::as_str) == Some("deprecated")
}

/// `info[key] === true`.
pub fn is_true(info: &Value, key: &str) -> bool {
    matches!(info.get(key), Some(Value::Bool(true)))
}

/// Model ID to its parsed reasoning options; models with none are omitted.
pub fn reasoning_by_model(entries: &ModelEntries) -> Map<String, Value> {
    entries
        .iter()
        .filter_map(|(id, info)| {
            let options = parse_reasoning_options(info.get("reasoning_options"));
            (!options.is_empty()).then(|| (id.clone(), Value::Array(options)))
        })
        .collect()
}

/// `provider.{api, shape, npm}` overrides. Absent fields are omitted, matching `JSON.stringify` of `undefined`.
pub fn model_overrides(entries: &ModelEntries) -> Map<String, Value> {
    entries
        .iter()
        .filter_map(|(id, info)| {
            let provider = info.get("provider")?;
            let fields = [
                ("api", provider.get("api")),
                ("shape", provider.get("shape")),
                ("npm", provider.get("npm")),
            ];
            if !fields.iter().any(|(_, value)| truthy(*value)) {
                return None;
            }
            let mut out = Map::new();
            for (key, value) in fields {
                if let Some(value) = value {
                    out.insert(key.to_owned(), value.clone());
                }
            }
            Some((id.clone(), Value::Object(out)))
        })
        .collect()
}
