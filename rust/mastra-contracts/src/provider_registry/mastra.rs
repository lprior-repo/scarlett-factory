//! The `mastra` gateway's `fetchProviders()` result (MastraGateway, provider-registry-B9YvVrng.js:127-152).
//! v1 lists the OpenRouter models of the loaded registry, `PROVIDER_REGISTRY["openrouter"]`, with their release dates.
//! v2 lists the chat-capable IDs from `/v1/models`.

use super::{Capabilities, Gateway, TransformError};
use crate::gateway_catalog::{openrouter_models, openrouter_release_dates};
use crate::js_json::JsStr;
use serde_json::{Map, Value, json};

const GATEWAY_ID: &str = "mastra";

/// The v1 gateway. `registry` is the loaded dist registry; `None` means the original falls back to its static bundle.
pub fn bundled_v1(registry: Option<&Value>) -> Result<Gateway, TransformError> {
    let (models, release_dates) = match registry {
        Some(registry) => from_registry(registry)?,
        None => compiled(),
    };
    Ok(build(models, release_dates))
}

/// The v2 gateway from its chat-capable IDs, in response order. A v2 response has no release dates.
pub fn remote_v2(models: Vec<String>) -> Gateway {
    build(models.into_iter().map(Value::String).collect(), None)
}

/// `openrouterConfig?.models ?? []` spread into a new array, and `modelReleaseDates` as-is (omitted when absent).
fn from_registry(registry: &Value) -> Result<(Vec<Value>, Option<Value>), TransformError> {
    let config = registry
        .get("providers")
        .and_then(|providers| providers.get("openrouter"))
        .and_then(Value::as_object);
    let models = match config.and_then(|config| config.get("models")) {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(items)) => items.clone(),
        // `[...text]` yields one element per code point, a lone surrogate as one element.
        Some(Value::String(text)) => JsStr::new(text)
            .code_points()
            .map(|point| Value::String(point.to_stored()))
            .collect(),
        Some(_) => return Err(TransformError("openrouter models is not iterable")),
    };
    let release_dates = config
        .and_then(|config| config.get("modelReleaseDates"))
        .cloned();
    Ok((models, release_dates))
}

/// The static OpenRouter list compiled into the binary, with its release dates.
fn compiled() -> (Vec<Value>, Option<Value>) {
    let mut models = Vec::new();
    let mut release_dates = Map::new();
    for model in openrouter_models() {
        models.push(Value::String(model.name.to_owned()));
    }
    for model in openrouter_release_dates() {
        release_dates.insert(model.name.to_owned(), json!(model.release_date));
    }
    (models, Some(Value::Object(release_dates)))
}

fn build(models: Vec<Value>, release_dates: Option<Value>) -> Gateway {
    let mut config = Map::new();
    config.insert("apiKeyEnvVar".to_owned(), json!("MASTRA_GATEWAY_API_KEY"));
    config.insert("apiKeyHeader".to_owned(), json!("Authorization"));
    config.insert("name".to_owned(), json!("Gateway"));
    config.insert("gateway".to_owned(), json!(GATEWAY_ID));
    config.insert("models".to_owned(), Value::Array(models));
    if let Some(release_dates) = release_dates {
        config.insert("modelReleaseDates".to_owned(), release_dates);
    }
    config.insert("docUrl".to_owned(), json!("https://mastra.ai/docs/gateway"));
    Gateway {
        id: GATEWAY_ID,
        providers: vec![(GATEWAY_ID.to_owned(), config)],
        capabilities: Capabilities::default(),
    }
}
