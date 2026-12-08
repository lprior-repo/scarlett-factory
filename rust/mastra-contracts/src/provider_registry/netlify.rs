//! Netlify AI Gateway transform (netlify-BT7R5zDf.js:54168-54185). The original builds one `netlify` provider whose
//! `models` list is every `${providerId}/${model}` pair. Any value the original's `for...of` or property access would
//! throw on becomes a `TransformError`, which skips the whole registry write.

use super::js::js_string;
use super::{Capabilities, Gateway, TransformError};
use crate::js_json::{JsStr, concat_js, ordered_entries};
use serde_json::{Map, Value, json};

const GATEWAY_ID: &str = "netlify";
const ERR_NO_PROVIDERS: &str = "Netlify response has no providers object";
const ERR_PROVIDER_NOT_OBJECT: &str = "Netlify provider entry has no models property";
const ERR_MODELS_NOT_ITERABLE: &str = "Netlify provider models are not iterable";

/// `Object.entries(data.providers)` for the value found at `providers`.
fn provider_entries(providers: &Value) -> Result<Vec<(String, &Value)>, TransformError> {
    match providers {
        Value::Object(map) => Ok(ordered_entries(map)
            .into_iter()
            .map(|(key, value)| (key.clone(), value))
            .collect()),
        Value::Array(items) => Ok(items
            .iter()
            .enumerate()
            .map(|(index, item)| (index.to_string(), item))
            .collect()),
        // Entries of a number or boolean are empty; a non-empty string yields one-character entries whose
        // `.models` is undefined, so iterating them throws.
        Value::String(text) if text.is_empty() => Ok(Vec::new()),
        Value::String(_) => Err(TransformError(ERR_PROVIDER_NOT_OBJECT)),
        Value::Number(_) | Value::Bool(_) => Ok(Vec::new()),
        Value::Null => Err(TransformError(ERR_NO_PROVIDERS)),
    }
}

/// The items `for (const model of provider.models)` visits, already converted by template-literal `ToString`.
fn provider_models(provider: &Value) -> Result<Vec<String>, TransformError> {
    let Value::Object(map) = provider else {
        return Err(TransformError(ERR_PROVIDER_NOT_OBJECT));
    };
    match map.get("models") {
        Some(Value::Array(items)) => Ok(items.iter().map(js_string).collect()),
        Some(Value::String(text)) => Ok(JsStr::new(text)
            .code_points()
            .map(|point| point.to_stored())
            .collect()),
        Some(_) | None => Err(TransformError(ERR_MODELS_NOT_ITERABLE)),
    }
}

pub fn fetch_providers(data: &Value) -> Result<Gateway, TransformError> {
    let providers = match data {
        Value::Object(map) => map.get("providers"),
        _ => None,
    };
    let providers = providers
        .filter(|value| !value.is_null())
        .ok_or(TransformError(ERR_NO_PROVIDERS))?;
    let mut models = Vec::new();
    for (provider_id, provider) in provider_entries(providers)? {
        for model in provider_models(provider)? {
            let joined = concat_js([
                JsStr::new(&provider_id),
                JsStr::new("/"),
                JsStr::new(&model),
            ]);
            models.push(Value::String(joined));
        }
    }
    let mut config = Map::new();
    config.insert(
        "apiKeyEnvVar".to_owned(),
        json!(["NETLIFY_TOKEN", "NETLIFY_SITE_ID"]),
    );
    config.insert("apiKeyHeader".to_owned(), json!("Authorization"));
    config.insert("name".to_owned(), json!("Netlify"));
    config.insert("gateway".to_owned(), json!("netlify"));
    config.insert("models".to_owned(), Value::Array(models));
    config.insert(
        "docUrl".to_owned(),
        json!("https://docs.netlify.com/build/ai-gateway/overview/"),
    );
    Ok(Gateway {
        id: GATEWAY_ID,
        providers: vec![(GATEWAY_ID.to_owned(), config)],
        capabilities: Capabilities::default(),
    })
}
