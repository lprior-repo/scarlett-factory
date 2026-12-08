//! The `mastra` gateway's `fetchProviders()` result (MastraGateway, provider-registry-B9YvVrng.js:127-152).
//! v1 lists the bundled OpenRouter models with their release dates. v2 lists the chat-capable IDs from `/v1/models`.

use super::{Capabilities, Gateway};
use crate::gateway_catalog::{openrouter_models, openrouter_release_dates};
use serde_json::{Map, Value, json};

const GATEWAY_ID: &str = "mastra";

/// The v1 gateway: the bundled OpenRouter model list, with its release dates.
pub fn bundled_v1() -> Gateway {
    let mut models = Vec::new();
    let mut release_dates = Map::new();
    for model in openrouter_models() {
        models.push(Value::String(model.name.to_owned()));
    }
    for model in openrouter_release_dates() {
        release_dates.insert(model.name.to_owned(), json!(model.release_date));
    }
    build(models, Some(release_dates))
}

/// The v2 gateway from its chat-capable IDs, in response order. A v2 response has no release dates.
pub fn remote_v2(models: Vec<String>) -> Gateway {
    build(models.into_iter().map(Value::String).collect(), None)
}

fn build(models: Vec<Value>, release_dates: Option<Map<String, Value>>) -> Gateway {
    let mut config = Map::new();
    config.insert("apiKeyEnvVar".to_owned(), json!("MASTRA_GATEWAY_API_KEY"));
    config.insert("apiKeyHeader".to_owned(), json!("Authorization"));
    config.insert("name".to_owned(), json!("Gateway"));
    config.insert("gateway".to_owned(), json!(GATEWAY_ID));
    config.insert("models".to_owned(), Value::Array(models));
    if let Some(release_dates) = release_dates {
        config.insert("modelReleaseDates".to_owned(), Value::Object(release_dates));
    }
    config.insert("docUrl".to_owned(), json!("https://mastra.ai/docs/gateway"));
    Gateway {
        id: GATEWAY_ID,
        providers: vec![(GATEWAY_ID.to_owned(), config)],
        capabilities: Capabilities::default(),
    }
}
