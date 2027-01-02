mod api_key_env;
pub mod js;
mod model_fields;

pub mod models_dev;
pub mod netlify;
pub mod reasoning;
mod registry_output;
pub mod render;
pub mod types;

pub use registry_output::{capability_file_name, capability_files, registry_json};
pub use types::generate_types_content;

use crate::contracts::js_json::sort_js_strings;
use serde_json::{Map, Value};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TransformError(pub &'static str);

impl std::fmt::Display for TransformError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0)
    }
}

impl std::error::Error for TransformError {}

#[derive(Default)]
pub struct Capabilities {
    pub attachment: Map<String, Value>,
    pub temperature: Map<String, Value>,
    pub structured_output: Map<String, Value>,
    pub reasoning: Map<String, Value>,
}

pub struct Gateway {
    pub id: &'static str,
    pub providers: Vec<(String, Map<String, Value>)>,
    pub capabilities: Capabilities,
}

#[derive(Default)]
pub struct Registry {
    pub providers: Map<String, Value>,
    pub models: Map<String, Value>,
    pub capabilities: Capabilities,
}

pub fn merge(gateways: Vec<Gateway>) -> Registry {
    let mut registry = Registry {
        providers: Map::new(),
        models: Map::new(),
        capabilities: Capabilities {
            attachment: Map::new(),
            temperature: Map::new(),
            structured_output: Map::new(),
            reasoning: Map::new(),
        },
    };
    for gateway in gateways {
        for (provider_id, mut config) in gateway.providers {
            let type_id = if gateway.id == "models.dev" {
                provider_id.clone()
            } else if provider_id == gateway.id {
                gateway.id.to_owned()
            } else {
                format!("{}/{provider_id}", gateway.id)
            };
            let mut models = models_of(&config);
            sort_js_strings(&mut models);
            let sorted = Value::Array(models.into_iter().map(Value::String).collect());
            config.insert("models".to_owned(), sorted.clone());
            registry.models.insert(type_id.clone(), sorted);
            registry
                .providers
                .insert(type_id.clone(), Value::Object(config));
            let source = &gateway.capabilities;
            copy_capability(
                &source.attachment,
                &provider_id,
                &type_id,
                &mut registry.capabilities.attachment,
            );
            copy_capability(
                &source.temperature,
                &provider_id,
                &type_id,
                &mut registry.capabilities.temperature,
            );
            copy_capability(
                &source.structured_output,
                &provider_id,
                &type_id,
                &mut registry.capabilities.structured_output,
            );
            copy_capability(
                &source.reasoning,
                &provider_id,
                &type_id,
                &mut registry.capabilities.reasoning,
            );
        }
    }
    registry
}

pub fn refresh(models_dev: &Value, netlify: &Value) -> Result<Registry, TransformError> {
    let models_dev = models_dev::fetch_providers(models_dev)?;
    let netlify = netlify::fetch_providers(netlify)?;
    Ok(merge(vec![models_dev, netlify]))
}

fn models_of(config: &Map<String, Value>) -> Vec<String> {
    match config.get("models") {
        Some(Value::Array(items)) => items
            .iter()
            .filter_map(|item| item.as_str().map(str::to_owned))
            .collect(),
        _ => Vec::new(),
    }
}

fn copy_capability(
    source: &Map<String, Value>,
    from: &str,
    to: &str,
    target: &mut Map<String, Value>,
) {
    if let Some(value) = source.get(from) {
        target.insert(to.to_owned(), value.clone());
    }
}
