//! The models.dev provider registry the Factory ships, read the way Mastra's `ModelsDevGateway`
//! reads it: a provider is served only when its registry entry names the `models.dev` gateway.

use std::sync::LazyLock;

use serde_json::Value;

const REGISTRY: &str = include_str!("../../parity/factory-mastra-provider-registry.json");

fn registry() -> Option<&'static Value> {
    static PARSED: LazyLock<Option<Value>> = LazyLock::new(|| serde_json::from_str(REGISTRY).ok());
    PARSED.as_ref()
}

/// The registry entry for `provider_id`, when its gateway is `models.dev`.
pub fn provider(provider_id: &str) -> Option<&'static Value> {
    let entry = registry()?.get("providers")?.get(provider_id)?;
    (entry.get("gateway")?.as_str()? == "models.dev").then_some(entry)
}

/// The base url: `<PROVIDER>_BASE_URL` (uppercased, `-` as `_`) overrides the registry `url`.
pub fn base_url(provider_id: &str) -> Option<String> {
    let env_name = format!(
        "{}_BASE_URL",
        provider_id.to_ascii_uppercase().replace('-', "_")
    );
    non_empty_env(&env_name).or_else(|| {
        provider(provider_id)?
            .get("url")?
            .as_str()
            .map(str::to_owned)
    })
}

/// The first non-empty variable named by `apiKeyEnvVar`, which may be a string or an array.
pub fn api_key(provider_id: &str) -> Option<String> {
    let entry = provider(provider_id)?;
    let names: Vec<&str> = match entry.get("apiKeyEnvVar")? {
        Value::String(name) => vec![name.as_str()],
        Value::Array(names) => names.iter().filter_map(Value::as_str).collect(),
        _ => return None,
    };
    names.into_iter().find_map(non_empty_env)
}

fn non_empty_env(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|value| !value.is_empty())
}

#[cfg(test)]
mod tests {
    use super::provider;

    #[test]
    fn serves_models_dev_providers_only() {
        assert!(provider("zhipuai").is_some());
        assert!(provider("no-such-provider").is_none());
        assert!(provider("netlify").is_none());
    }
}

/// Every provider entry in the shipped registry, whatever its gateway (`PROVIDER_REGISTRY`).
pub fn all_providers() -> Option<&'static serde_json::Map<String, Value>> {
    registry()?.get("providers")?.as_object()
}
