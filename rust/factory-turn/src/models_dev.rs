//! The models.dev provider registry the Factory ships, read the way Mastra's `ModelsDevGateway`
//! reads it: a provider is served only when its registry entry names the `models.dev` gateway.

use std::sync::LazyLock;

use serde_json::Value;

const REGISTRY: &str = include_str!("../../parity/factory-mastra-provider-registry.json");

fn registry() -> Option<&'static Value> {
    static PARSED: LazyLock<Option<Value>> = LazyLock::new(|| serde_json::from_str(REGISTRY).ok());
    PARSED.as_ref()
}

/// The registry entry for `provider_id`, whatever its gateway. Native providers (openai,
/// anthropic, google) read their key and base url from here.
pub fn registry_entry(provider_id: &str) -> Option<&'static Value> {
    registry()?.get("providers")?.get(provider_id)
}

/// The registry entry for `provider_id`, when its gateway is `models.dev`: only these are served
/// through the generic chat fallback.
pub fn provider(provider_id: &str) -> Option<&'static Value> {
    let entry = registry_entry(provider_id)?;
    (entry.get("gateway")?.as_str()? == "models.dev").then_some(entry)
}

/// The base url for `model_id`, as Mastra's gateway builds it: `<PROVIDER>_BASE_URL` (uppercased,
/// `-` as `_`) wins, then the model's override `api`, then the registry `url`.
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

/// The base url: `<PROVIDER>_BASE_URL` (uppercased, `-` as `_`) overrides the registry `url`.
pub fn base_url(provider_id: &str) -> Option<String> {
    env_base_url(provider_id).or_else(|| registry_url(provider_id))
}

/// Whether the model's registry override names the `responses` shape, which Mastra serves over
/// the OpenAI Responses wire whatever the provider is.
pub fn uses_responses(provider_id: &str, model_id: &str) -> bool {
    model_override(provider_id, model_id)
        .and_then(|entry| entry.get("shape")?.as_str())
        .is_some_and(|shape| shape == "responses")
}

/// The `@ai-sdk` package serving `model_id`: the model override's `npm`, else the provider's.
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

/// The first non-empty variable named by `apiKeyEnvVar`, which may be a string or an array.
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
        // Native providers are read through the ungated entry, so their key and base url do not
        // depend on the models.dev serving guard.
        assert!(registry_entry("openai").is_some());
        assert!(registry_entry("anthropic").is_some());
        assert!(registry_entry("google").is_some());
        assert!(registry_entry("no-such-provider").is_none());
    }

    #[test]
    fn responses_shape_comes_from_the_model_override() {
        // registry aixy.modelOverrides["openai/gpt-6-luna"].shape === "responses"
        assert!(uses_responses("aixy", "openai/gpt-6-luna"));
        // registry aixy.modelOverrides["anthropic/claude-haiku-5-5"] has no shape
        assert!(!uses_responses("aixy", "anthropic/claude-haiku-5-5"));
        assert!(!uses_responses("aixy", "no-such-model"));
        assert!(!uses_responses("openai", "gpt-5.5"));
    }

    #[test]
    fn model_override_api_sets_the_base_url_before_the_registry_url() {
        // registry aixy.modelOverrides["openai/gpt-6-luna"].api === aixy.url
        let base = model_base_url("aixy", "openai/gpt-6-luna");
        assert_eq!(base.as_deref(), Some("https://api.aixy-gateway.com/v1"));
        assert_eq!(model_base_url("no-such-provider", "x"), None);
    }
}
