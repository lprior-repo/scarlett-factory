use rig_core::catalog::{Catalog, ModelSpec};
use rig_core::completion::CacheRetention;
use rig_core::providers::registry::{Format, ProviderId};
use serde::Serialize;
use serde_json::Value;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CatalogError(pub String);

#[derive(Debug, Clone, PartialEq)]
pub struct ModelEntry {
    pub id: String,
    pub provider: String,
    pub model_name: String,
    pub has_api_key: bool,
    pub release_date: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CustomProviderRecord {
    pub provider_id: String,
    pub user_id: Option<String>,
    pub models: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StoredCredential {
    OAuth,
    ApiKey { key: String },
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TenantScope {
    User,
    Org,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TenantCredential {
    OAuth,
    ApiKey { key: String },
    Other(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TenantRecord {
    pub scope: TenantScope,
    pub provider: String,
    pub credential: TenantCredential,
}

#[derive(Debug, Clone, Copy)]
pub enum Mode<'a> {
    Local,
    Tenant(&'a [TenantRecord]),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    OAuth,
    ApiKey,
}

pub trait CatalogPorts {
    fn available_models(&self) -> Result<Vec<ModelEntry>, CatalogError>;
    fn stored_credential(&self, provider_id: &str) -> Option<StoredCredential>;
    fn has_stored_api_key(&self, provider: &str) -> bool;
    fn reasoning_options(&self, model_id: &str) -> Option<Value>;
    fn custom_providers(&self) -> Result<Vec<CustomProviderRecord>, CatalogError>;
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CatalogModel {
    pub id: String,
    pub provider: String,
    pub model_name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub release_date: Option<String>,
    pub has_api_key: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reasoning_options: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub credential_label: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub credential_holder: Option<&'static str>,
}

const CODEX_FAST_MODELS: [&str; 11] = [
    "gpt-6.2-sol",
    "gpt-6.2-astra",
    "gpt-6.1-sol",
    "gpt-6.1-terra",
    "gpt-6-astra",
    "gpt-6-sol",
    "gpt-6-luna",
    "gpt-5.6",
    "gpt-5.6-sol",
    "gpt-5.5",
    "gpt-5.4",
];

const BEDROCK_CROSS_REGION_PREFIXES: [&str; 8] = [
    "global.", "us-gov.", "us.", "eu.", "apac.", "jp.", "au.", "in.",
];

const UNQUALIFIED_PROVIDER_ORDER: [&str; 5] = [
    rig_core::providers::anthropic::PROVIDER_NAME,
    rig_core::providers::openai::PROVIDER_NAME,
    rig_core::providers::gemini::PROVIDER_NAME,
    rig_core::providers::deepseek::PROVIDER_NAME,
    rig_core::providers::xai::PROVIDER_NAME,
];

fn map_rig_provider_alias(provider: &str) -> &str {
    match provider {
        "amazon-bedrock" | "aws-bedrock" => "aws_bedrock",
        "google" => rig_core::providers::gemini::PROVIDER_NAME,
        "google-vertex" => "vertexai",
        "github-copilot" => rig_core::providers::copilot::PROVIDER_NAME,
        "openai-codex" => rig_core::providers::chatgpt::PROVIDER_NAME,
        "azure" => rig_core::providers::azure::PROVIDER_NAME,
        "togetherai" => rig_core::providers::together::PROVIDER_NAME,
        "moonshotai" => rig_core::providers::moonshot::PROVIDER_NAME,
        "xiaomi" => rig_core::providers::xiaomimimo::PROVIDER_NAME,
        "ollama-cloud" => rig_core::providers::ollama::PROVIDER_NAME,
        other => other,
    }
}

fn strip_bedrock_cross_region_prefix(model: &str) -> &str {
    BEDROCK_CROSS_REGION_PREFIXES
        .iter()
        .find_map(|prefix| model.strip_prefix(prefix))
        .unwrap_or(model)
}

fn lookup_rig_provider_model(
    catalog: &'static Catalog,
    vendor: &str,
    model: &str,
) -> Option<&'static ModelSpec> {
    let provider = ProviderId::catalog(vendor)?;
    if let Some(resolved) = catalog.get(provider, model) {
        return Some(resolved.spec);
    }
    let stripped = model
        .split_once(':')
        .and_then(|(format, model)| Format::named(format).map(|_| model))?;
    if stripped.is_empty() {
        return None;
    }
    catalog
        .get(provider, stripped)
        .map(|resolved| resolved.spec)
}

/// Resolve a Scarlett or rig-core model identifier against `rig_core::catalog::Catalog::builtin()`.
///
/// Strips any `:fast` suffix, maps Scarlett provider aliases (`amazon-bedrock`, `google`,
/// `google-vertex`, `github-copilot`, `openai-codex`) to rig-core vendor ids, strips Bedrock
/// cross-region prefixes (`us.`, `eu.`, `global.`, `apac.`, etc.), and checks `ANTHROPIC`,
/// `OPENAI`, `GEMINI`, `DEEPSEEK`, `XAI` in deterministic order when no provider prefix is given.
pub fn resolve_rig_model_spec(model_id: &str) -> Option<&'static ModelSpec> {
    let trimmed = model_id.trim();
    let normalized = trimmed.strip_suffix(":fast").unwrap_or(trimmed);
    if normalized.is_empty() {
        return None;
    }

    let catalog = Catalog::builtin();
    if let Some((raw_provider, raw_model)) = normalized.split_once('/') {
        if raw_provider.is_empty() || raw_model.is_empty() {
            return None;
        }
        let lower_provider = raw_provider.to_ascii_lowercase();
        let vendor = map_rig_provider_alias(lower_provider.as_str());
        if vendor == "aws_bedrock" {
            let stripped = strip_bedrock_cross_region_prefix(raw_model);
            return lookup_rig_provider_model(catalog, vendor, stripped).or_else(|| {
                (stripped != raw_model)
                    .then(|| lookup_rig_provider_model(catalog, vendor, raw_model))
                    .flatten()
            });
        }
        if lower_provider == "openai-codex" {
            return lookup_rig_provider_model(catalog, vendor, raw_model).or_else(|| {
                lookup_rig_provider_model(
                    catalog,
                    rig_core::providers::openai::PROVIDER_NAME,
                    raw_model,
                )
            });
        }
        return lookup_rig_provider_model(catalog, vendor, raw_model);
    }

    UNQUALIFIED_PROVIDER_ORDER
        .iter()
        .find_map(|vendor| lookup_rig_provider_model(catalog, vendor, normalized))
}

pub fn model_context_window(model_id: &str) -> Option<u32> {
    resolve_rig_model_spec(model_id).and_then(|spec| spec.context_window)
}

pub fn model_output_limit(model_id: &str) -> Option<u32> {
    resolve_rig_model_spec(model_id).and_then(ModelSpec::output_limit)
}

pub fn model_cache_retentions(model_id: &str) -> &'static [CacheRetention] {
    resolve_rig_model_spec(model_id).map_or(&[], |spec| spec.caching.retention.as_slice())
}

pub fn model_supports_long_cache(model_id: &str) -> bool {
    model_cache_retentions(model_id).contains(&CacheRetention::Long)
}

pub fn model_openai_prompt_cache_retention(model_id: &str) -> Option<&'static str> {
    let spec = resolve_rig_model_spec(model_id)?;
    let is_openai_family = matches!(
        spec.provider.vendor(),
        rig_core::providers::openai::PROVIDER_NAME
            | rig_core::providers::chatgpt::PROVIDER_NAME
            | rig_core::providers::azure::PROVIDER_NAME
    );
    if !is_openai_family {
        return None;
    }
    let retention = &spec.caching.retention;
    if retention.contains(&CacheRetention::Long) {
        Some("24h")
    } else if retention.contains(&CacheRetention::Short) {
        Some("in_memory")
    } else {
        None
    }
}

fn is_codex_fast_model(model_name: &str) -> bool {
    if CODEX_FAST_MODELS.contains(&model_name) {
        return true;
    }
    let catalog = Catalog::builtin();
    [
        rig_core::providers::openai::PROVIDER_NAME,
        rig_core::providers::chatgpt::PROVIDER_NAME,
    ]
    .into_iter()
    .filter_map(|vendor| lookup_rig_provider_model(catalog, vendor, model_name))
    .any(|spec| spec.details.modes.contains_key("fast"))
}

fn strip_gateway_prefix(model_id: &str) -> &str {
    model_id
}

fn fast_selection_model(model_id: &str) -> Option<&str> {
    let model = strip_gateway_prefix(model_id)
        .strip_prefix("openai/")?
        .strip_suffix(":fast")?;
    (!model.is_empty() && !model.contains(['/', ':'])).then_some(model)
}

pub fn with_codex_fast_models(models: Vec<CatalogModel>, codex_oauth: bool) -> Vec<CatalogModel> {
    let mut listed = Vec::with_capacity(models.len());
    for model in models {
        if fast_selection_model(&model.id).is_some() {
            continue;
        }
        let fast_entry = (codex_oauth
            && model.has_api_key
            && model.id.starts_with("openai/")
            && fast_selection_model(&format!("{}:fast", model.id))
                .is_some_and(is_codex_fast_model))
        .then(|| CatalogModel {
            id: format!("{}:fast", model.id),
            model_name: format!("{}:fast", model.model_name),
            ..model.clone()
        });
        listed.push(model);
        listed.extend(fast_entry);
    }
    listed
}

#[cfg(test)]
mod tests {
    use rig_core::completion::CacheRetention;

    use super::{
        CatalogModel, model_cache_retentions, model_context_window,
        model_openai_prompt_cache_retention, model_output_limit, model_supports_long_cache,
        resolve_rig_model_spec, with_codex_fast_models,
    };

    fn openai_catalog_model(id: &str, name: &str) -> CatalogModel {
        CatalogModel {
            id: id.to_owned(),
            provider: "openai".to_owned(),
            model_name: name.to_owned(),
            release_date: None,
            has_api_key: true,
            reasoning_options: None,
            credential_label: None,
            credential_holder: None,
        }
    }

    #[test]
    fn resolve_rig_model_spec_handles_aliases_fast_suffix_and_bedrock_regions() -> Result<(), Box<dyn std::error::Error>> {
        let fast = resolve_rig_model_spec("openai/gpt-5.4:fast").ok_or("gpt-5.4:fast")?;
        assert_eq!(fast.provider.vendor(), "openai");
        assert_eq!(fast.id, "gpt-5.4");

        let bedrock_us =
            resolve_rig_model_spec("amazon-bedrock/us.anthropic.claude-sonnet-4-5-20250929-v1:0")
                .ok_or("bedrock us")?;
        assert_eq!(bedrock_us.provider.vendor(), "aws_bedrock");
        assert_eq!(bedrock_us.id, "anthropic.claude-sonnet-4-5-20250929-v1:0");

        let bedrock_apac = resolve_rig_model_spec("amazon-bedrock/apac.anthropic.claude-sonnet-5")
            .ok_or("bedrock apac stripped")?;
        assert_eq!(bedrock_apac.provider.vendor(), "aws_bedrock");
        assert_eq!(bedrock_apac.id, "anthropic.claude-sonnet-5");

        let bedrock_eu = resolve_rig_model_spec("amazon-bedrock/eu.anthropic.claude-opus-4-6-v1")
            .ok_or("bedrock eu")?;
        assert_eq!(bedrock_eu.id, "anthropic.claude-opus-4-6-v1");

        let bedrock_global =
            resolve_rig_model_spec("amazon-bedrock/global.anthropic.claude-sonnet-5")
                .ok_or("bedrock global")?;
        assert_eq!(bedrock_global.id, "anthropic.claude-sonnet-5");

        let google = resolve_rig_model_spec("google/gemini-2.5-flash").ok_or("google alias")?;
        assert_eq!(google.provider.vendor(), "gcp.gemini");

        let vertex =
            resolve_rig_model_spec("google-vertex/gemini-3-flash-preview").ok_or("vertex alias")?;
        assert_eq!(vertex.provider.vendor(), "vertexai");

        let copilot =
            resolve_rig_model_spec("github-copilot/claude-opus-4.6").ok_or("copilot alias")?;
        assert_eq!(copilot.provider.vendor(), "copilot");

        let codex = resolve_rig_model_spec("openai-codex/gpt-6.2-sol").ok_or("codex alias")?;
        assert_eq!(codex.provider.vendor(), "chatgpt");

        assert!(resolve_rig_model_spec("").is_none());
        assert!(resolve_rig_model_spec(":fast").is_none());
        assert!(resolve_rig_model_spec("openai/:fast").is_none());
        assert!(resolve_rig_model_spec("openai/no-such-model").is_none());
        Ok(())
    }

    #[test]
    fn resolve_rig_model_spec_strips_legacy_format_prefixes() -> Result<(), Box<dyn std::error::Error>> {
        let cases = [
            ("openai/openai:gpt-5.4", "openai", "gpt-5.4"),
            (
                "anthropic/anthropic:claude-haiku-4-5",
                "anthropic",
                "claude-haiku-4-5",
            ),
            (
                "google/gemini:gemini-2.5-flash",
                "gcp.gemini",
                "gemini-2.5-flash",
            ),
        ];
        for (model_id, vendor, model) in cases {
            let spec = resolve_rig_model_spec(model_id).ok_or(model_id)?;
            assert_eq!(spec.provider.vendor(), vendor);
            assert_eq!(spec.id, model);
        }

        for model_id in ["openai/openai:", "openai/anthropic:", "openai/gemini:"] {
            assert_eq!(resolve_rig_model_spec(model_id), None);
        }
        Ok(())
    }

    #[test]
    fn resolve_rig_model_spec_checks_unqualified_providers_in_deterministic_order() -> Result<(), Box<dyn std::error::Error>> {
        let claude = resolve_rig_model_spec("claude-sonnet-4-6").ok_or("anthropic")?;
        assert_eq!(claude.provider.vendor(), "anthropic");

        let gpt = resolve_rig_model_spec("gpt-5.4").ok_or("openai")?;
        assert_eq!(gpt.provider.vendor(), "openai");

        let gemini = resolve_rig_model_spec("gemini-2.5-flash").ok_or("gemini")?;
        assert_eq!(gemini.provider.vendor(), "gcp.gemini");

        let deepseek = resolve_rig_model_spec("deepseek-v4-pro").ok_or("deepseek")?;
        assert_eq!(deepseek.provider.vendor(), "deepseek");

        let grok = resolve_rig_model_spec("grok-3").ok_or("xai")?;
        assert_eq!(grok.provider.vendor(), "xai");
        Ok(())
    }

    #[test]
    fn context_window_and_output_limit_come_from_rig_catalog() {
        assert_eq!(model_context_window("openai/gpt-5.4"), Some(1_050_000));
        assert_eq!(model_output_limit("openai/gpt-5.4:fast"), Some(128_000));
        assert_eq!(
            model_context_window("anthropic/claude-haiku-4-5"),
            Some(200_000)
        );
        assert_eq!(
            model_output_limit("anthropic/claude-haiku-4-5"),
            Some(64_000)
        );
        assert_eq!(model_context_window("openai/no-such-model"), None);
        assert_eq!(model_output_limit("openai/no-such-model"), None);
    }

    #[test]
    fn cache_retention_helpers_reflect_rig_catalog_metadata() {
        assert_eq!(
            model_cache_retentions("openai/gpt-4o"),
            &[CacheRetention::Short]
        );
        assert!(!model_supports_long_cache("openai/gpt-4o"));
        assert_eq!(
            model_openai_prompt_cache_retention("openai/gpt-4o"),
            Some("in_memory")
        );

        assert!(model_supports_long_cache("openai/gpt-5.4"));
        assert_eq!(
            model_openai_prompt_cache_retention("openai/gpt-5.4"),
            Some("24h")
        );
        assert_eq!(
            model_openai_prompt_cache_retention("openai/gpt-5.4:fast"),
            Some("24h")
        );
        assert_eq!(
            model_openai_prompt_cache_retention("openai-codex/gpt-6.2-sol"),
            Some("24h")
        );
        assert_eq!(model_openai_prompt_cache_retention("openai/dall-e-3"), None);

        assert!(model_supports_long_cache("anthropic/claude-sonnet-4-6"));
        assert_eq!(
            model_openai_prompt_cache_retention("anthropic/claude-sonnet-4-6"),
            None
        );

        assert!(model_cache_retentions("openai/no-such-model").is_empty());
        assert!(!model_supports_long_cache("openai/no-such-model"));
        assert_eq!(
            model_openai_prompt_cache_retention("openai/no-such-model"),
            None
        );
    }

    #[test]
    fn with_codex_fast_models_supplements_hardcoded_list_with_rig_catalog_modes() {
        let models = vec![
            openai_catalog_model("openai/gpt-5.4", "GPT-5.4"),
            openai_catalog_model("openai/gpt-5.3-codex", "GPT-5.3 Codex"),
            openai_catalog_model("openai/gpt-5.4-nano", "GPT-5.4 Nano"),
        ];

        let with_fast = with_codex_fast_models(models.clone(), true);
        let ids: Vec<&str> = with_fast.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(
            ids,
            vec![
                "openai/gpt-5.4",
                "openai/gpt-5.4:fast",
                "openai/gpt-5.3-codex",
                "openai/gpt-5.3-codex:fast",
                "openai/gpt-5.4-nano",
            ]
        );

        let without_oauth = with_codex_fast_models(models, false);
        let ids_no_oauth: Vec<&str> = without_oauth.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(
            ids_no_oauth,
            vec![
                "openai/gpt-5.4",
                "openai/gpt-5.3-codex",
                "openai/gpt-5.4-nano",
            ]
        );
    }
}
