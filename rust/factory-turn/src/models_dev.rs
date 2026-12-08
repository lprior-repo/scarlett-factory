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

/// The base url for `model_id` from the registry: the model's override `api`, else the provider's
/// registry `url`. Environment never names an endpoint here; a caller passes it explicitly.
pub fn model_base_url(provider_id: &str, model_id: &str) -> Option<String> {
    model_override(provider_id, model_id)
        .and_then(|entry| entry.get("api")?.as_str().map(str::to_owned))
        .or_else(|| registry_url(provider_id))
}

/// The registry base url for `provider_id`.
pub fn base_url(provider_id: &str) -> Option<String> {
    registry_url(provider_id)
}

fn registry_url(provider_id: &str) -> Option<String> {
    registry_entry(provider_id)?
        .get("url")?
        .as_str()
        .map(str::to_owned)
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
