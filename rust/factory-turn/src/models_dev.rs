use std::sync::LazyLock;

use serde_json::Value;

const REGISTRY: &str = include_str!("../../parity/factory-mastra-provider-registry.json");

fn registry() -> Option<&'static Value> {
    static PARSED: LazyLock<Option<Value>> = LazyLock::new(|| serde_json::from_str(REGISTRY).ok());
    PARSED.as_ref()
}

pub fn registry_entry(provider_id: &str) -> Option<&'static Value> {
    registry()?.get("providers")?.get(provider_id)
}

pub fn provider(provider_id: &str) -> Option<&'static Value> {
    let entry = registry_entry(provider_id)?;
    (entry.get("gateway")?.as_str()? == "models.dev").then_some(entry)
}

pub fn model_base_url(provider_id: &str, model_id: &str) -> Option<String> {
    env_base_url(provider_id)
        .or_else(|| {
            model_override(provider_id, model_id)?
                .get("api")?
                .as_str()
                .map(str::to_owned)
        })
        .or_else(|| registry_url(provider_id))
}

pub fn base_url(provider_id: &str) -> Option<String> {
    env_base_url(provider_id).or_else(|| registry_url(provider_id))
}

pub fn uses_responses(provider_id: &str, model_id: &str) -> bool {
    model_override(provider_id, model_id)
        .and_then(|entry| entry.get("shape")?.as_str())
        .is_some_and(|shape| shape == "responses")
}

pub fn npm(provider_id: &str, model_id: &str) -> Option<&'static str> {
    model_override(provider_id, model_id)
        .and_then(|entry| entry.get("npm")?.as_str())
        .or_else(|| registry_entry(provider_id)?.get("npm")?.as_str())
}

fn model_override(provider_id: &str, model_id: &str) -> Option<&'static Value> {
    registry_entry(provider_id)?
        .get("modelOverrides")?
        .get(model_id)
}

fn env_base_url(provider_id: &str) -> Option<String> {
    let env_name = format!(
        "{}_BASE_URL",
        provider_id.to_ascii_uppercase().replace('-', "_")
    );
    non_empty_env(&env_name)
}

fn registry_url(provider_id: &str) -> Option<String> {
    registry_entry(provider_id)?
        .get("url")?
        .as_str()
        .map(str::to_owned)
}

pub fn api_key(provider_id: &str) -> Option<String> {
    let entry = registry_entry(provider_id)?;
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
    use super::{model_base_url, provider, registry_entry, uses_responses};

    #[test]
    fn serves_models_dev_providers_only() {
        assert!(provider("zhipuai").is_some());
        assert!(provider("no-such-provider").is_none());
        assert!(provider("netlify").is_none());
    }

    #[test]
    fn native_providers_resolve_without_the_chat_gateway() {
        assert!(registry_entry("openai").is_some());
        assert!(registry_entry("anthropic").is_some());
        assert!(registry_entry("google").is_some());
        assert!(registry_entry("no-such-provider").is_none());
    }

    #[test]
    fn responses_shape_comes_from_the_model_override() {
        assert!(uses_responses("aixy", "openai/gpt-6-luna"));
        assert!(!uses_responses("aixy", "anthropic/claude-haiku-5-5"));
        assert!(!uses_responses("aixy", "no-such-model"));
        assert!(!uses_responses("openai", "gpt-5.5"));
    }

    #[test]
    fn model_override_api_sets_the_base_url_before_the_registry_url() {
        let base = model_base_url("aixy", "openai/gpt-6-luna");
        assert_eq!(base.as_deref(), Some("https://api.aixy-gateway.com/v1"));
        assert_eq!(model_base_url("no-such-provider", "x"), None);
    }
}
