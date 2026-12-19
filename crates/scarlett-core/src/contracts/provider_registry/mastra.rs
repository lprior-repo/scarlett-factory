use super::{Capabilities, Gateway, TransformError};
use crate::contracts::gateway_catalog::{openrouter_models, openrouter_release_dates};
use serde_json::{Map, Value, json};

const GATEWAY_ID: &str = "mastra";

pub fn bundled_v1(registry: Option<&Value>) -> Result<Gateway, TransformError> {
    let (models, release_dates) = match registry {
        Some(registry) => from_registry(registry)?,
        None => compiled(),
    };
    Ok(build(models, release_dates))
}

pub fn remote_v2(models: Vec<String>) -> Gateway {
    build(models.into_iter().map(Value::String).collect(), None)
}

fn from_registry(registry: &Value) -> Result<(Vec<Value>, Option<Value>), TransformError> {
    let config = registry
        .get("providers")
        .and_then(|providers| providers.get("openrouter"))
        .and_then(Value::as_object);
    let models = match config.and_then(|config| config.get("models")) {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(items)) => items.clone(),
        Some(Value::String(text)) => text
            .chars()
            .map(|ch| Value::String(ch.to_string()))
            .collect(),
        Some(_) => return Err(TransformError("openrouter models is not iterable")),
    };
    let release_dates = config
        .and_then(|config| config.get("modelReleaseDates"))
        .cloned();
    Ok((models, release_dates))
}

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
