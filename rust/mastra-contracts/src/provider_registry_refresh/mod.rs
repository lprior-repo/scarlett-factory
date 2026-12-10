





use serde_json::{Map, Value};

use crate::js_json::ordered_entries;

mod models_dev;
mod netlify;
mod render;

pub use models_dev::models_dev_catalog;
pub use netlify::netlify_catalog;
pub use render::{render_capability_files, render_dist_json, render_global_json, render_types};


#[derive(Debug, Clone, Default, PartialEq)]
pub struct Capabilities {
    pub attachment: Map<String, Value>,
    pub temperature: Map<String, Value>,
    pub structured_output: Map<String, Value>,
    pub reasoning: Map<String, Value>,
}


#[derive(Debug, Clone, PartialEq)]
pub struct ProviderEntry {
    pub provider_id: String,
    
    pub config: Map<String, Value>,
    
    pub models: Vec<String>,
}


#[derive(Debug, Clone, PartialEq)]
pub struct GatewayCatalog {
    pub gateway_id: &'static str,
    pub providers: Vec<ProviderEntry>,
    pub capabilities: Capabilities,
}


#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderCatalogError {
    pub gateway_id: &'static str,
    pub reason: &'static str,
}


#[derive(Debug, Clone, Default, PartialEq)]
pub struct Registry {
    pub providers: Map<String, Value>,
    pub models: Map<String, Value>,
    pub capabilities: Capabilities,
}



pub fn merge(
    catalogs: Vec<Result<GatewayCatalog, ProviderCatalogError>>,
) -> Result<Registry, ProviderCatalogError> {
    let mut registry = Registry::default();
    for catalog in catalogs {
        let catalog = catalog?;
        let is_registry = catalog.gateway_id == "models.dev";
        for entry in catalog.providers {
            let type_id = if is_registry {
                entry.provider_id.clone()
            } else if entry.provider_id == catalog.gateway_id {
                catalog.gateway_id.to_owned()
            } else {
                format!("{}/{}", catalog.gateway_id, entry.provider_id)
            };
            let caps = &catalog.capabilities;
            copy_capability(&caps.attachment, &entry.provider_id, &type_id, &mut registry.capabilities.attachment);
            copy_capability(&caps.temperature, &entry.provider_id, &type_id, &mut registry.capabilities.temperature);
            copy_capability(
                &caps.structured_output,
                &entry.provider_id,
                &type_id,
                &mut registry.capabilities.structured_output,
            );
            copy_capability(&caps.reasoning, &entry.provider_id, &type_id, &mut registry.capabilities.reasoning);
            registry.models.insert(
                type_id.clone(),
                Value::Array(entry.models.into_iter().map(Value::String).collect()),
            );
            registry.providers.insert(type_id, Value::Object(entry.config));
        }
    }
    Ok(registry)
}

fn copy_capability(
    source: &Map<String, Value>,
    provider_id: &str,
    type_id: &str,
    target: &mut Map<String, Value>,
) {
    if let Some(value) = source.get(provider_id) {
        target.insert(type_id.to_owned(), value.clone());
    }
}


fn is_truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null | Value::Bool(false)) => false,
        Some(Value::Number(number)) => number.as_f64() != Some(0.0),
        Some(Value::String(text)) => !text.is_empty(),
        Some(_) => true,
    }
}


fn object_entries(value: &Value) -> Vec<(String, &Value)> {
    match value {
        Value::Object(map) => ordered_entries(map)
            .map(|(key, item)| (key.clone(), item))
            .collect(),
        Value::Array(items) => items
            .iter()
            .enumerate()
            .map(|(index, item)| (index.to_string(), item))
            .collect(),
        _ => Vec::new(),
    }
}

fn sorted_strings(mut values: Vec<String>) -> Vec<String> {
    crate::js_json::sort_js_strings(&mut values);
    values
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn catalog(gateway_id: &'static str, provider_id: &str, models: &[&str]) -> GatewayCatalog {
        let models = sorted_strings(models.iter().map(|m| (*m).to_owned()).collect());
        let mut config = Map::new();
        config.insert("name".to_owned(), json!(provider_id));
        config.insert("models".to_owned(), json!(models));
        GatewayCatalog {
            gateway_id,
            providers: vec![ProviderEntry {
                provider_id: provider_id.to_owned(),
                config,
                models,
            }],
            capabilities: Capabilities::default(),
        }
    }

    #[test]
    fn netlify_namespaces_non_gateway_provider_ids() {
        let registry = merge(vec![Ok(catalog("netlify", "openai", &["gpt"]))])
            .expect("catalog merges");
        assert!(registry.providers.contains_key("netlify/openai"));
    }

    #[test]
    fn failed_gateway_aborts_the_merge() {
        let failure = ProviderCatalogError {
            gateway_id: "netlify",
            reason: "fetch failed",
        };
        let result = merge(vec![Ok(catalog("models.dev", "a", &["m"])), Err(failure.clone())]);
        assert_eq!(result, Err(failure));
    }
}
