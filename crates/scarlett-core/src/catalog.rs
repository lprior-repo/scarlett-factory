#![forbid(unsafe_code)]

use std::sync::LazyLock;

use serde_json::{Map, Value};

pub fn providers() -> Option<&'static Map<String, Value>> {
    static REGISTRY: LazyLock<Option<Value>> = LazyLock::new(|| {
        match serde_json::from_str(include_str!(concat!(
            env!("OUT_DIR"),
            "/factory-provider-registry.json"
        ))) {
            Ok(value) => Some(value),
            Err(_) => None,
        }
    });
    REGISTRY.as_ref()?.get("providers")?.as_object()
}

pub fn registry_entry(provider_id: &str) -> Option<&'static Value> {
    providers()?.get(provider_id)
}

pub fn provider(provider_id: &str) -> Option<&'static Value> {
    let entry = registry_entry(provider_id)?;
    (entry.get("gateway")?.as_str()? == "models.dev").then_some(entry)
}

#[cfg(test)]
mod tests {
    use super::providers;

    #[test]
    fn embedded_provider_catalog_has_known_providers() {
        let providers = providers().expect("embedded provider registry is an object");
        assert!(providers.contains_key("openai"));
        assert!(providers.contains_key("anthropic"));
    }
}
