#![forbid(unsafe_code)]

//! Builds the FB14 model catalog from the embedded provider registry, so the
//! routes serve the same providers the rest of the server can reach.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use rig_core::catalog::ModelSpec;
use scarlett_core::catalog;
use scarlett_runtime::agents::model_catalog::resolve_rig_model_spec;
use serde_json::Value;

use super::super::factory_model_reasoning::{ReasoningOption, ReasoningRegistry};
use super::models::{Catalog, ModelEntry, ProviderEntry};

/// The endpoint overrides an operator may set: one per provider from the
/// settings file, plus `OPENAI_BASE_URL`, which repoints the openai
/// provider with the highest precedence.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProviderOverrides {
    providers: BTreeMap<String, String>,
    openai: Option<String>,
}

/// Providers whose registry entry has no base URL and no native default
/// cannot be called over HTTP and are not listed.
pub fn registry_catalog() -> Arc<Catalog> {
    let reasoning = ReasoningRegistry::pinned().ok();
    let overrides = endpoint_overrides();
    let providers = catalog::providers().map_or_else(Vec::new, |providers| {
        providers
            .iter()
            .filter_map(|(id, entry)| provider_entry(id, entry, reasoning.as_ref(), &overrides))
            .collect()
    });
    Arc::new(Catalog { providers })
}

fn provider_entry(
    id: &str,
    entry: &Value,
    reasoning: Option<&ReasoningRegistry>,
    overrides: &ProviderOverrides,
) -> Option<ProviderEntry> {
    let base_url = provider_base_url(id, entry, overrides)?;
    let models = entry
        .get("models")
        .and_then(Value::as_array)
        .map_or_else(Vec::new, |models| {
            models
                .iter()
                .filter_map(Value::as_str)
                .map(|model| model_entry(id, model, reasoning))
                .collect()
        });
    let first = models.first().map(|model| model.id.clone());
    Some(ProviderEntry {
        id: id.to_owned(),
        display_name: entry
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or(id)
            .to_owned(),
        adapter: adapter_id(id),
        base_url,
        api_key_url: entry
            .get("docUrl")
            .and_then(Value::as_str)
            .map(str::to_owned),
        api_key_header: entry
            .get("apiKeyHeader")
            .and_then(Value::as_str)
            .map(str::to_owned),
        priority: 0,
        aliases: Vec::new(),
        default_model: first.clone(),
        expected_secret_name: entry
            .get("apiKeyEnvVar")
            .and_then(env_var_name)
            .map(str::to_owned),
        probe_model: first,
        accepts_api_key: entry.get("apiKeyEnvVar").is_some(),
        listed: true,
        enabled: true,
        models,
    })
}

/// The registry URL for `id`, or the native default for a provider the
/// registry ships without one.
fn registry_base_url(id: &str, entry: &Value) -> Option<String> {
    if let Some(url) = entry.get("url").and_then(Value::as_str) {
        let url = url.trim_end_matches('/');
        if !url.is_empty() {
            return Some(url.to_owned());
        }
    }
    match id {
        "openai" => Some("https://api.openai.com/v1".to_owned()),
        "anthropic" => Some("https://api.anthropic.com".to_owned()),
        "google" => Some("https://generativelanguage.googleapis.com".to_owned()),
        _ => None,
    }
}

/// Layered base URLs, as Fabro's catalog builds them: the registry first,
/// then the operator's `[llm.providers.<id>].base_url` setting, then
/// `OPENAI_BASE_URL` for the openai provider. Unlike the Fabro lithos, Rig
/// appends request paths to the base URL itself, so a configured value is
/// kept verbatim apart from a trailing slash.
pub fn provider_base_url(id: &str, entry: &Value, overrides: &ProviderOverrides) -> Option<String> {
    if id == "openai" {
        if let Some(url) = overrides.openai.as_deref() {
            return Some(url.trim_end_matches('/').to_owned());
        }
    }
    if let Some(url) = overrides.providers.get(id) {
        return Some(url.trim_end_matches('/').to_owned());
    }
    registry_base_url(id, entry)
}

/// The operator's endpoint overrides, read from the Fabro settings file.
pub fn endpoint_overrides() -> ProviderOverrides {
    let mut overrides = settings_source().map_or_else(ProviderOverrides::default, |source| {
        provider_overrides_from_settings(&source)
    });
    if let Some(url) = std::env::var_os("OPENAI_BASE_URL")
        .filter(|value| !value.is_empty())
        .and_then(|value| value.into_string().ok())
    {
        overrides.openai = Some(url);
    }
    overrides
}

fn settings_source() -> Option<String> {
    let path = std::env::var_os("SCARLETT_FABRO_SETTINGS")
        .map(std::path::PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME")
                .map(|home| std::path::PathBuf::from(home).join(".fabro/settings.toml"))
        })?;
    std::fs::read_to_string(path).ok()
}

fn provider_overrides_from_settings(source: &str) -> ProviderOverrides {
    let Ok(value) = toml::from_str::<toml::Value>(source) else {
        return ProviderOverrides::default();
    };
    let Some(providers) = value
        .get("llm")
        .and_then(|llm| llm.get("providers"))
        .and_then(toml::Value::as_table)
    else {
        return ProviderOverrides::default();
    };
    let mut overrides = ProviderOverrides::default();
    for (id, provider) in providers {
        let Some(url) = provider
            .get("base_url")
            .and_then(toml::Value::as_str)
            .filter(|url| !url.is_empty())
        else {
            continue;
        };
        if id == "openai" {
            overrides.openai = Some(url.to_owned());
        } else {
            overrides.providers.insert(id.clone(), url.to_owned());
        }
    }
    overrides
}

fn env_var_name(value: &Value) -> Option<&str> {
    match value {
        Value::String(name) => Some(name.as_str()),
        Value::Array(names) => names.iter().find_map(Value::as_str),
        _ => None,
    }
}

/// The wire family the provider's base URL speaks. Registry gateways are
/// OpenAI-compatible unless they are one of the native wire families.
fn adapter_id(provider: &str) -> String {
    match provider {
        "openai" => "openai-responses",
        "anthropic" => "anthropic-messages",
        "google" => "google-generate-content",
        _ => "openai-chat-completions",
    }
    .to_owned()
}

fn model_limits(
    qualified: Option<&ModelSpec>,
    unqualified: Option<&ModelSpec>,
) -> (Option<u64>, Option<u64>) {
    let context_window = qualified
        .and_then(|spec| spec.context_window)
        .or_else(|| unqualified.and_then(|spec| spec.context_window))
        .map(u64::from);
    let max_output = qualified
        .and_then(ModelSpec::output_limit)
        .or_else(|| unqualified.and_then(ModelSpec::output_limit))
        .map(u64::from);
    (context_window, max_output)
}

fn model_entry(provider: &str, model: &str, reasoning: Option<&ReasoningRegistry>) -> ModelEntry {
    let qualified = format!("{provider}/{model}");
    let spec = resolve_rig_model_spec(&qualified);
    let fallback = spec
        .is_none_or(|spec| spec.context_window.is_none() || spec.output_limit().is_none())
        .then(|| resolve_rig_model_spec(model))
        .flatten();
    let (context_window, max_output) = model_limits(spec, fallback);
    let reasoning_effort = reasoning_effort(&qualified, reasoning);
    ModelEntry {
        id: model.to_owned(),
        provider: provider.to_owned(),
        family: model.split(['/', '-']).next().map(str::to_owned),
        display_name: model.to_owned(),
        context_window,
        max_output,
        training: None,
        knowledge_cutoff: None,
        tools: false,
        vision: false,
        reasoning: !reasoning_effort.is_empty(),
        prompt_cache: false,
        sampling: true,
        reasoning_effort,
        input_cost_per_mtok: None,
        output_cost_per_mtok: None,
        cache_input_cost_per_mtok: None,
        estimated_output_tps: None,
        aliases: Vec::new(),
        small_default: false,
    }
}

fn reasoning_effort(qualified: &str, reasoning: Option<&ReasoningRegistry>) -> Vec<String> {
    reasoning
        .and_then(|registry| registry.get_model_reasoning_options(qualified))
        .map_or_else(Vec::new, |options| {
            options
                .iter()
                .flat_map(|option| match option {
                    ReasoningOption::Effort { values } => values.clone(),
                    ReasoningOption::BudgetTokens { .. } | ReasoningOption::Toggle => Vec::new(),
                })
                .collect::<BTreeSet<_>>()
                .into_iter()
                .collect()
        })
}

/// Reverse of `factory_model_projection::get_auth_provider_id`: credential rows
/// are stored under the sign-in provider id, while the catalog uses the
/// registry provider id.
pub fn catalog_provider_for_credential(stored: &str) -> &str {
    match stored {
        "openai-codex" => "openai",
        "kimi-for-coding" => "kimi-code-plan-cn",
        other => other,
    }
}

/// Registry provider id for a catalog provider's stored credential row.
pub fn stored_provider_for_catalog(provider: &str) -> &str {
    super::super::factory_model_projection::get_auth_provider_id(provider)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn model_limits_fall_back_independently() {
        let provider = rig_core::providers::registry::ProviderId::catalog("openai")
            .expect("openai catalog provider");
        let context_only = ModelSpec::new(provider, "context").with_context_window(100_000);
        let output_only = ModelSpec::new(provider, "output").with_max_output_tokens(20_000);

        assert_eq!(
            model_limits(Some(&context_only), Some(&output_only)),
            (Some(100_000), Some(20_000))
        );
        assert_eq!(
            model_limits(Some(&output_only), Some(&context_only)),
            (Some(100_000), Some(20_000))
        );
        assert_eq!(
            model_limits(Some(&context_only), None),
            (Some(100_000), None)
        );
        assert_eq!(model_limits(Some(&output_only), None), (None, Some(20_000)));
        assert_eq!(model_limits(None, None), (None, None));
    }

    #[test]
    fn model_entry_falls_back_to_unqualified_model_limits() {
        let entry = model_entry("unknown", "grok-3", None);
        assert_eq!(entry.context_window, Some(131_072));
        assert_eq!(entry.max_output, None);
    }

    #[test]
    fn settings_overlay_repoints_a_provider() {
        let overrides = provider_overrides_from_settings(
            "[llm.providers.acme]\nbase_url = \"http://127.0.0.1:8817/v1\"\n",
        );
        assert_eq!(
            overrides.providers.get("acme").map(String::as_str),
            Some("http://127.0.0.1:8817/v1")
        );

        let entry = serde_json::json!({"url": "https://gateway.example.com"});
        let base = provider_base_url("acme", &entry, &overrides);
        assert_eq!(base.as_deref(), Some("http://127.0.0.1:8817/v1"));
        assert_eq!(overrides.openai, None);
    }

    #[test]
    fn settings_openai_entry_repoints_openai() {
        let overrides = provider_overrides_from_settings(
            "[llm.providers.openai]\nbase_url = \"http://127.0.0.1:8817\"\n",
        );
        assert_eq!(overrides.openai.as_deref(), Some("http://127.0.0.1:8817"));
        assert!(overrides.providers.is_empty());
    }

    #[test]
    fn malformed_settings_are_ignored() {
        let overrides = provider_overrides_from_settings("[llm.providers\n");
        assert_eq!(overrides, ProviderOverrides::default());
    }

    #[test]
    fn settings_repoint_openai() {
        let overrides = provider_overrides_from_settings(
            "[llm.providers.openai]\nbase_url = \"http://127.0.0.1:8817\"\n",
        );
        let entry = serde_json::json!({});
        assert_eq!(
            provider_base_url("openai", &entry, &overrides).as_deref(),
            Some("http://127.0.0.1:8817")
        );
    }

    #[test]
    fn native_providers_have_registry_defaults() {
        let overrides = ProviderOverrides::default();
        let empty = serde_json::json!({});
        assert_eq!(
            provider_base_url("openai", &empty, &overrides).as_deref(),
            Some("https://api.openai.com/v1")
        );
        assert_eq!(
            provider_base_url("anthropic", &empty, &overrides).as_deref(),
            Some("https://api.anthropic.com")
        );
        assert_eq!(
            provider_base_url("google", &empty, &overrides).as_deref(),
            Some("https://generativelanguage.googleapis.com")
        );
        assert_eq!(provider_base_url("mystery", &empty, &overrides), None);
    }

    #[test]
    fn credential_provider_ids_map_back_to_catalog_ids() {
        assert_eq!(catalog_provider_for_credential("openai-codex"), "openai");
        assert_eq!(
            catalog_provider_for_credential("kimi-for-coding"),
            "kimi-code-plan-cn"
        );
        assert_eq!(catalog_provider_for_credential("anthropic"), "anthropic");
        assert_eq!(stored_provider_for_catalog("openai"), "openai-codex");
        assert_eq!(stored_provider_for_catalog("anthropic"), "anthropic");
    }
}
