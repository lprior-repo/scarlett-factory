#![forbid(unsafe_code)]

//! Builds the FB14 model catalog from the embedded provider registry, so the
//! routes serve the same providers the rest of the server can reach.

use std::collections::BTreeSet;
use std::sync::Arc;

use scarlett_core::catalog;
use scarlett_runtime::agents::model_catalog::{model_context_window, model_output_limit};
use serde_json::Value;

use super::super::factory_model_reasoning::{ReasoningOption, ReasoningRegistry};
use super::models::{Catalog, ModelEntry, ProviderEntry};

/// Providers whose registry entry has no base URL cannot be called over HTTP
/// and are not listed.
pub fn registry_catalog() -> Arc<Catalog> {
    let reasoning = ReasoningRegistry::pinned().ok();
    let providers = catalog::providers().map_or_else(Vec::new, |providers| {
        providers
            .iter()
            .filter_map(|(id, entry)| provider_entry(id, entry, reasoning.as_ref()))
            .collect()
    });
    Arc::new(Catalog { providers })
}

fn provider_entry(
    id: &str,
    entry: &Value,
    reasoning: Option<&ReasoningRegistry>,
) -> Option<ProviderEntry> {
    let base_url = entry.get("url")?.as_str()?.trim_end_matches('/').to_owned();
    if base_url.is_empty() {
        return None;
    }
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

fn model_entry(provider: &str, model: &str, reasoning: Option<&ReasoningRegistry>) -> ModelEntry {
    let qualified = format!("{provider}/{model}");
    let context_window = model_context_window(&qualified)
        .or_else(|| model_context_window(model))
        .map(u64::from);
    let max_output = model_output_limit(&qualified)
        .or_else(|| model_output_limit(model))
        .map(u64::from);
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
