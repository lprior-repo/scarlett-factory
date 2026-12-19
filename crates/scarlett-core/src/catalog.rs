#![forbid(unsafe_code)]

use std::sync::LazyLock;

use serde_json::{Map, Value};

pub fn providers() -> Option<&'static Map<String, Value>> {
    static REGISTRY: LazyLock<Option<Value>> = LazyLock::new(|| {
        serde_json::from_str(include_str!(
            "../assets/factory-mastra-provider-registry.json"
        ))
        .ok()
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
