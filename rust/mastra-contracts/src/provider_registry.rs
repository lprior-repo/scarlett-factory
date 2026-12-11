mod api_key_env;
pub mod js;
pub mod mastra;
mod model_fields;
pub mod models_dev;
pub mod netlify;
pub mod reasoning;
mod registry_output;
pub mod render;
pub mod types;

pub use registry_output::{
    capability_file_name, capability_files, generate_types_content, registry_json,
};

use crate::js_json::sort_js_strings;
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
    let mut registry = Registry::default();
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
            let sorted = Value::Array(models.iter().cloned().map(Value::String).collect());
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn capability_file_name_percent_encodes_like_encode_uri_component() {
        assert_eq!(capability_file_name("openai"), "openai.json");
        assert_eq!(capability_file_name("moonshotai/x"), "moonshotai%2Fx.json");
        assert_eq!(capability_file_name("a b~(c)!*'"), "a%20b~(c)!*'.json");
    }

    #[test]
    fn types_content_matches_original_generator_bytes() {
        let models = vec![
            (
                "openai".to_owned(),
                vec!["gpt-4o".to_owned(), "gpt-4o-mini".to_owned()],
            ),
            ("my-provider".to_owned(), vec!["a".to_owned()]),
            (
                "moonshotai/x".to_owned(),
                vec!["m1".to_owned(), "m2".to_owned()],
            ),
            (
                "long-provider".to_owned(),
                (0..12).map(|i| format!("model-number-{i}")).collect(),
            ),
        ];
        assert_eq!(
            generate_types_content(&models),
            include_str!("provider_registry_golden/provider-types.generated.d.ts")
        );
    }

    fn oracle_providers() -> Map<String, Value> {
        json!({
            "openai": {"name": "OpenAI", "models": ["gpt-4o", "gpt-4o-mini"], "gateway": "models.dev", "url": "https://api.openai.com/v1"},
            "my-provider": {"name": "Mine", "models": ["a"], "gateway": "netlify"},
            "moonshotai/x": {"name": "X", "models": ["m1", "m2"], "gateway": "models.dev"},
            "long-provider": {"name": "Long", "models": (0..12).map(|i| format!("model-number-{i}")).collect::<Vec<_>>(), "gateway": "models.dev"}
        })
        .as_object()
        .cloned()
        .unwrap_or_default()
    }

    fn oracle_models() -> Map<String, Value> {
        json!({
            "openai": ["gpt-4o", "gpt-4o-mini"],
            "my-provider": ["a"],
            "moonshotai/x": ["m1", "m2"],
            "long-provider": (0..12).map(|i| format!("model-number-{i}")).collect::<Vec<_>>()
        })
        .as_object()
        .cloned()
        .unwrap_or_default()
    }

    #[test]
    fn registry_json_matches_original_writer_bytes() {
        let rendered = registry_json(&oracle_providers(), Some(&oracle_models()));
        assert_eq!(
            rendered.ok().as_deref(),
            Some(include_str!(
                "provider_registry_golden/provider-registry.json"
            ))
        );
    }

    #[test]
    fn capability_files_match_original_writer_bytes() {
        let att = json!({"openai": ["gpt-4o"]})
            .as_object()
            .cloned()
            .unwrap_or_default();
        let temp = json!({"moonshotai/x": ["m1"]})
            .as_object()
            .cloned()
            .unwrap_or_default();
        let so = Map::new();
        let rsn = json!({"openai": {"gpt-4o": [{"id": "low"}, {"id": "high"}]}})
            .as_object()
            .cloned()
            .unwrap_or_default();
        let files = capability_files(&att, &temp, &so, &rsn).unwrap_or_default();
        let openai = files
            .iter()
            .find(|(name, _)| name == "openai.json")
            .map(|(_, c)| c.as_str());
        let moon = files
            .iter()
            .find(|(name, _)| name == "moonshotai%2Fx.json")
            .map(|(_, c)| c.as_str());
        assert_eq!(
            openai,
            Some(include_str!(
                "provider_registry_golden/capability-openai.json"
            ))
        );
        assert_eq!(
            moon,
            Some(include_str!(
                "provider_registry_golden/capability-temperature.json"
            ))
        );
        assert_eq!(files.len(), 2);
    }
}
