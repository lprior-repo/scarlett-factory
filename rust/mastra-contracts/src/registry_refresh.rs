//! Pure planning for the live provider-registry refresh, mirroring `syncGateways`,
//! `startAutoRefresh`, and `syncGlobalCacheToLocal` in `@mastra/core`'s `provider-registry`.
//! The shell performs HTTP, filesystem, and timer effects; this module decides what they are.
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use serde_json::{Map, Value, json};

use crate::gateway_catalog::{CatalogError, decode_v2_catalog_response};
use crate::provider_merge::MergedRegistry;
use crate::provider_registry::{capability_files, generate_types_content, registry_json};

/// `36e5`: the hourly scheduler interval.
pub const REFRESH_INTERVAL_MS: i64 = 3_600_000;
/// Attempts per gateway before that gateway counts as failed.
pub const MAX_FETCH_ATTEMPTS: u32 = 3;

const NETLIFY_DOC_URL: &str = "https://docs.netlify.com/build/ai-gateway/overview/";
const MASTRA_DOC_URL: &str = "https://mastra.ai/docs/gateway";
const MODELS_DEV_CATALOG_URL: &str = "https://models.dev/api.json";
const NETLIFY_PROVIDERS_URL: &str = "https://api.netlify.com/api/v1/ai-gateway/providers";

/// `process.env.X === "true" || "1"` style flags, which the original reads as truthy strings.
fn is_true_flag(value: Option<&str>) -> bool {
    matches!(value, Some("true" | "1"))
}

/// `MASTRA_DEV` decides whether the registry is dynamic (refreshable at runtime).
#[must_use]
pub fn is_dynamic(mastra_dev: Option<&str>) -> bool {
    is_true_flag(mastra_dev)
}

/// `MASTRA_OFFLINE` disables every network refresh.
#[must_use]
pub fn is_offline(mastra_offline: Option<&str>) -> bool {
    is_true_flag(mastra_offline)
}

/// Whether `startAutoRefresh` is called at load and actually runs. The original starts it when
/// `MASTRA_AUTO_REFRESH_PROVIDERS` is `"true"` or, unless it is exactly `"false"`, when
/// `MASTRA_DEV` is set; `startAutoRefresh` then returns unless dynamic loading (also `MASTRA_DEV`)
/// is on. Offline always wins.
#[must_use]
pub fn should_autostart(
    mastra_dev: Option<&str>,
    mastra_offline: Option<&str>,
    auto_refresh: Option<&str>,
) -> bool {
    !is_offline(mastra_offline) && is_dynamic(mastra_dev) && auto_refresh != Some("false")
}

/// The `mastra` gateway is enabled only when `MASTRA_GATEWAY_API_KEY` is a non-empty string.
#[must_use]
pub fn mastra_gateway_enabled(api_key: Option<&str>) -> bool {
    api_key.is_some_and(|key| !key.is_empty())
}

/// Delay after failed attempt `failed_attempt` (1-based), or `None` when no attempts remain.
/// The original sleeps `min(1000 * 2^(attempt-1), 5000)` ms between attempts.
#[must_use]
pub fn retry_delay(failed_attempt: u32) -> Option<Duration> {
    if failed_attempt >= MAX_FETCH_ATTEMPTS {
        return None;
    }
    let exponent = failed_attempt.saturating_sub(1).min(16);
    let ms = 1000_u64.saturating_mul(1_u64 << exponent).min(5000);
    Some(Duration::from_millis(ms))
}

/// The gateway's source URLs, for the shell to fetch.
#[must_use]
pub fn models_dev_url() -> &'static str {
    MODELS_DEV_CATALOG_URL
}

/// Netlify's provider listing URL.
#[must_use]
pub fn netlify_providers_url() -> &'static str {
    NETLIFY_PROVIDERS_URL
}

/// A stored refresh timestamp as `getLastRefreshTimeFromDisk` sees it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StampRead {
    /// No stamp file.
    Missing,
    /// A parsed `parseInt` value, in epoch milliseconds.
    At(i64),
    /// `parseInt` gave NaN or a value outside JavaScript's `Date` range. The original's
    /// `new Date(...)` is then truthy but `now - date` is NaN, so it is never stale.
    Unparseable,
    /// The stamp file exists but cannot be read. The original sets `modelRouterCacheFailed`,
    /// which blocks the initial refresh and stops the hourly timer.
    ReadFailed,
}

/// Process-wide count of registry writes to `dist`. Readers compare it to decide when to reload,
/// standing in for the original's `registryData = null` after a successful refresh.
static REGISTRY_REVISION: AtomicU64 = AtomicU64::new(0);

/// Record that `dist` changed, so native registry readers reload it on next use.
pub fn bump_registry_revision() {
    REGISTRY_REVISION.fetch_add(1, Ordering::AcqRel);
}

/// The current registry revision; see [`bump_registry_revision`].
#[must_use]
pub fn registry_revision() -> u64 {
    REGISTRY_REVISION.load(Ordering::Acquire)
}

/// Parse the stamp file's contents like `new Date(parseInt(text.trim(), 10))`.
#[must_use]
pub fn parse_stamp(text: &str) -> StampRead {
    const DATE_LIMIT: i64 = 8_640_000_000_000_000;
    let trimmed = text.trim();
    let (sign, digits) = match trimmed.as_bytes().first() {
        Some(b'-') => (-1_i64, &trimmed[1..]),
        Some(b'+') => (1_i64, &trimmed[1..]),
        _ => (1_i64, trimmed),
    };
    let end = digits
        .bytes()
        .position(|byte| !byte.is_ascii_digit())
        .unwrap_or(digits.len());
    if end == 0 {
        return StampRead::Unparseable;
    }
    let Ok(magnitude) = digits[..end].parse::<i64>() else {
        return StampRead::Unparseable;
    };
    let value = sign.saturating_mul(magnitude);
    if value.abs() > DATE_LIMIT {
        StampRead::Unparseable
    } else {
        StampRead::At(value)
    }
}

/// Whether `startAutoRefresh` runs its initial sync: `!flag && (!last || now - last > interval)`.
#[must_use]
pub fn initial_sync_due(stamp: StampRead, now_ms: i64) -> bool {
    match stamp {
        StampRead::Missing => true,
        StampRead::At(last) => now_ms.saturating_sub(last) > REFRESH_INTERVAL_MS,
        StampRead::Unparseable | StampRead::ReadFailed => false,
    }
}

/// The text written to `gateway-refresh-time`: `date.getTime().toString()`.
#[must_use]
pub fn stamp_text(now_ms: i64) -> String {
    now_ms.to_string()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RefreshError {
    /// A gateway response did not have the shape the original reads (throws in JavaScript).
    InvalidGatewayResponse {
        gateway: &'static str,
    },
    Catalog(CatalogError),
    Merge(crate::provider_merge::MergeError),
    Json(String),
}

impl std::fmt::Display for RefreshError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidGatewayResponse { gateway } => {
                write!(f, "{gateway} response has an invalid shape")
            }
            Self::Catalog(error) => write!(f, "{error}"),
            Self::Merge(error) => write!(f, "{error}"),
            Self::Json(message) => write!(f, "{message}"),
        }
    }
}

impl std::error::Error for RefreshError {}

impl From<CatalogError> for RefreshError {
    fn from(error: CatalogError) -> Self {
        Self::Catalog(error)
    }
}

impl From<crate::provider_merge::MergeError> for RefreshError {
    fn from(error: crate::provider_merge::MergeError) -> Self {
        Self::Merge(error)
    }
}

/// The models.dev source URL and gateway id, so the shell can pair fetch and parse.
pub const MODELS_DEV_GATEWAY: &str = "models.dev";
pub const NETLIFY_GATEWAY: &str = "netlify";
pub const MASTRA_GATEWAY: &str = "mastra";

/// Build the `netlify` gateway's providers map from Netlify's listing:
/// one `"<provider>/<model>"` entry per model, under a single `netlify` config.
///
/// # Errors
/// Returns [`RefreshError::InvalidGatewayResponse`] when `providers` or a model list is missing.
pub fn netlify_providers(data: &Value) -> Result<Map<String, Value>, RefreshError> {
    let invalid = || RefreshError::InvalidGatewayResponse {
        gateway: NETLIFY_GATEWAY,
    };
    let providers = data
        .get("providers")
        .and_then(Value::as_object)
        .ok_or_else(invalid)?;
    let mut models: Vec<Value> = Vec::new();
    for (provider_id, provider) in providers {
        let list = provider
            .get("models")
            .and_then(Value::as_array)
            .ok_or_else(invalid)?;
        for model in list {
            let model = model.as_str().ok_or_else(invalid)?;
            models.push(Value::String(format!("{provider_id}/{model}")));
        }
    }
    let config = json!({
        "apiKeyEnvVar": ["NETLIFY_TOKEN", "NETLIFY_SITE_ID"],
        "apiKeyHeader": "Authorization",
        "name": "Netlify",
        "gateway": NETLIFY_GATEWAY,
        "models": models,
        "docUrl": NETLIFY_DOC_URL,
    });
    let mut out = Map::new();
    out.insert(NETLIFY_GATEWAY.to_owned(), config);
    Ok(out)
}

/// Build the `mastra` gateway's providers map. `model_release_dates` is present only for v1,
/// where the models come from the openrouter entry of the registry.
#[must_use]
pub fn mastra_providers(
    models: Vec<String>,
    model_release_dates: Option<Map<String, Value>>,
) -> Map<String, Value> {
    let mut config = Map::new();
    config.insert("apiKeyEnvVar".to_owned(), json!("MASTRA_GATEWAY_API_KEY"));
    config.insert("apiKeyHeader".to_owned(), json!("Authorization"));
    config.insert("name".to_owned(), json!("Gateway"));
    config.insert("gateway".to_owned(), json!(MASTRA_GATEWAY));
    config.insert(
        "models".to_owned(),
        Value::Array(models.into_iter().map(Value::String).collect()),
    );
    if let Some(dates) = model_release_dates {
        config.insert("modelReleaseDates".to_owned(), Value::Object(dates));
    }
    config.insert("docUrl".to_owned(), json!(MASTRA_DOC_URL));
    let mut out = Map::new();
    out.insert(MASTRA_GATEWAY.to_owned(), Value::Object(config));
    out
}

/// The v1 model list and release dates, read from the registry's `openrouter` entry
/// (`PROVIDER_REGISTRY["openrouter"].models ?? []`).
#[must_use]
pub fn v1_models_from_registry(
    providers: &Map<String, Value>,
) -> (Vec<String>, Option<Map<String, Value>>) {
    let Some(openrouter) = providers.get("openrouter") else {
        return (Vec::new(), None);
    };
    let models = openrouter
        .get("models")
        .and_then(Value::as_array)
        .map(|list| {
            list.iter()
                .filter_map(|model| model.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default();
    let dates = openrouter
        .get("modelReleaseDates")
        .and_then(Value::as_object)
        .cloned();
    (models, dates)
}

/// The v2 model list from a successful `/v1/models` response.
///
/// # Errors
/// Propagates the catalog decoding error for non-2xx or malformed bodies.
pub fn mastra_v2_models(status: u16, body: &str) -> Result<Vec<String>, RefreshError> {
    Ok(decode_v2_catalog_response(status, body)?)
}

/// Every artifact one successful refresh writes, as file contents.
#[derive(Debug, PartialEq, Eq)]
pub struct RegistryArtifacts {
    /// `provider-registry.json` for the cache, including the `models` key.
    pub cache_json: String,
    /// `provider-registry.json` for the package `dist`, without the `models` key.
    pub dist_json: String,
    /// `provider-types.generated.d.ts`, identical in the cache and in `dist`.
    pub types: String,
    /// `(file name, contents)` capability files, identical in the cache and in `dist`.
    pub capabilities: Vec<(String, String)>,
}

/// Build every artifact from a merged registry.
///
/// # Errors
/// Returns [`RefreshError::Json`] if serialization fails.
pub fn registry_artifacts(merged: &MergedRegistry) -> Result<RegistryArtifacts, RefreshError> {
    let to_json = |error: serde_json::Error| RefreshError::Json(error.to_string());
    let cache_json = registry_json(&merged.providers, Some(&merged.models)).map_err(to_json)?;
    let dist_json = registry_json(&merged.providers, None).map_err(to_json)?;
    let model_lists: Vec<(String, Vec<String>)> = merged
        .models
        .iter()
        .map(|(provider, list)| {
            let names = list
                .as_array()
                .map(|items| {
                    items
                        .iter()
                        .filter_map(|item| item.as_str().map(str::to_owned))
                        .collect()
                })
                .unwrap_or_default();
            (provider.clone(), names)
        })
        .collect();
    let types = generate_types_content(&model_lists);
    let capabilities = capability_files(
        &merged.attachment,
        &merged.temperature,
        &merged.structured_output,
        &merged.reasoning,
    )
    .map_err(to_json)?;
    Ok(RegistryArtifacts {
        cache_json,
        dist_json,
        types,
        capabilities,
    })
}

/// The inputs to the load-time cache-to-dist sync. `None` means the file does not exist.
#[derive(Debug, Clone, Copy)]
pub struct CacheSyncInputs<'a> {
    pub cache_json: Option<&'a str>,
    pub cache_types: Option<&'a str>,
    pub dist_json: Option<&'a str>,
    pub dist_types: Option<&'a str>,
}

/// What the load-time sync does to disk. Nothing is planned when neither cache file exists.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct CacheSyncPlan {
    /// Create the `dist` and `dist/llm/model` directories.
    pub ensure_dirs: bool,
    /// Atomically write this content to `dist/provider-registry.json`.
    pub write_dist_json: Option<String>,
    /// Delete the cache `provider-registry.json`, which is not valid JSON.
    pub remove_cache_json: bool,
    /// Atomically write this content to `dist/llm/model/provider-types.generated.d.ts`.
    pub write_dist_types: Option<String>,
    /// Delete the cache `.d.ts`, which has numeric `readonly` entries.
    pub remove_cache_types: bool,
}

/// `/readonly\s+\d/` without a regex: a `readonly` keyword, whitespace, then an ASCII digit.
fn has_readonly_numeric(text: &str) -> bool {
    text.match_indices("readonly").any(|(index, keyword)| {
        let after = &text[index + keyword.len()..];
        after.starts_with(char::is_whitespace)
            && after.trim_start().starts_with(|c: char| c.is_ascii_digit())
    })
}

/// `syncGlobalCacheToLocal`: copy valid cache files into `dist` when they differ, drop a cache
/// JSON that does not parse (which also skips the `.d.ts` step), and drop a `.d.ts` with
/// numeric `readonly` entries.
#[must_use]
pub fn plan_cache_sync(inputs: CacheSyncInputs<'_>) -> CacheSyncPlan {
    let mut plan = CacheSyncPlan::default();
    if inputs.cache_json.is_none() && inputs.cache_types.is_none() {
        return plan;
    }
    plan.ensure_dirs = true;
    if let Some(cache_json) = inputs.cache_json {
        if serde_json::from_str::<Value>(cache_json).is_err() {
            plan.remove_cache_json = true;
            return plan;
        }
        if inputs.dist_json != Some(cache_json) {
            plan.write_dist_json = Some(cache_json.to_owned());
        }
    }
    if let Some(cache_types) = inputs.cache_types {
        if has_readonly_numeric(cache_types) {
            plan.remove_cache_types = true;
        } else if inputs.dist_types != Some(cache_types) {
            plan.write_dist_types = Some(cache_types.to_owned());
        }
    }
    plan
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gating_matches_original_env_rules() {
        assert!(should_autostart(Some("true"), None, None));
        assert!(should_autostart(Some("1"), None, Some("true")));
        assert!(!should_autostart(Some("false"), None, None));
        assert!(!should_autostart(Some("true"), Some("1"), None));
        assert!(!should_autostart(Some("true"), None, Some("false")));
        assert!(!should_autostart(None, None, Some("true")));
        assert!(!should_autostart(None, None, None));
        assert!(is_dynamic(Some("true")));
        assert!(!is_dynamic(Some("yes")));
    }

    #[test]
    fn mastra_gateway_needs_non_empty_key() {
        assert!(!mastra_gateway_enabled(None));
        assert!(!mastra_gateway_enabled(Some("")));
        assert!(mastra_gateway_enabled(Some("msk-gateway-x")));
    }

    #[test]
    fn retry_backoff_is_1s_then_2s_then_stops() {
        assert_eq!(retry_delay(1), Some(Duration::from_millis(1000)));
        assert_eq!(retry_delay(2), Some(Duration::from_millis(2000)));
        assert_eq!(retry_delay(3), None);
    }

    #[test]
    fn stamp_parses_like_parse_int() {
        assert_eq!(
            parse_stamp(" 1700000000000\n"),
            StampRead::At(1_700_000_000_000)
        );
        assert_eq!(parse_stamp("123abc"), StampRead::At(123));
        assert_eq!(parse_stamp("-5"), StampRead::At(-5));
        assert_eq!(parse_stamp("abc"), StampRead::Unparseable);
        assert_eq!(parse_stamp(""), StampRead::Unparseable);
        assert_eq!(parse_stamp("9999999999999999999"), StampRead::Unparseable);
    }

    #[test]
    fn initial_sync_follows_stamp_and_cache_health() {
        let now = 100_000_000_000;
        assert!(initial_sync_due(StampRead::Missing, false, now));
        assert!(!initial_sync_due(StampRead::Missing, true, now));
        assert!(!initial_sync_due(StampRead::At(now - 1000), false, now));
        assert!(initial_sync_due(
            StampRead::At(now - REFRESH_INTERVAL_MS - 1),
            false,
            now
        ));
        assert!(!initial_sync_due(StampRead::Unparseable, false, now));
    }

    #[test]
    fn netlify_flattens_provider_models_with_slash_prefix() {
        let data = json!({"providers": {"openai": {"models": ["gpt-5"]}, "anthropic": {"models": ["c1", "c2"]}}});
        let out = netlify_providers(&data).unwrap_or_default();
        let config = &out["netlify"];
        assert_eq!(
            config["models"],
            json!(["openai/gpt-5", "anthropic/c1", "anthropic/c2"])
        );
        assert_eq!(
            config["apiKeyEnvVar"],
            json!(["NETLIFY_TOKEN", "NETLIFY_SITE_ID"])
        );
    }

    #[test]
    fn netlify_rejects_missing_providers() {
        assert!(netlify_providers(&json!({})).is_err());
    }

    #[test]
    fn mastra_v1_config_carries_release_dates() {
        let dates = Map::from_iter([("m".to_owned(), json!("2025-01-01"))]);
        let out = mastra_providers(vec!["m".to_owned()], Some(dates));
        let keys: Vec<&str> = out["mastra"]
            .as_object()
            .map(|map| map.keys().map(String::as_str).collect())
            .unwrap_or_default();
        assert_eq!(
            keys,
            [
                "apiKeyEnvVar",
                "apiKeyHeader",
                "name",
                "gateway",
                "models",
                "modelReleaseDates",
                "docUrl"
            ]
        );
    }

    #[test]
    fn cache_sync_plans_copy_when_different_and_skips_dts_after_bad_json() {
        let plan = plan_cache_sync(CacheSyncInputs {
            cache_json: Some("{\"a\":1}"),
            cache_types: Some("type T = 1;"),
            dist_json: Some("{}"),
            dist_types: Some("type T = 1;"),
        });
        assert_eq!(plan.write_dist_json.as_deref(), Some("{\"a\":1}"));
        assert_eq!(plan.write_dist_types, None);

        let plan = plan_cache_sync(CacheSyncInputs {
            cache_json: Some("not json"),
            cache_types: Some("type T = 1;"),
            dist_json: None,
            dist_types: None,
        });
        assert!(plan.remove_cache_json);
        assert_eq!(plan.write_dist_types, None);
        assert!(!plan.remove_cache_types);
    }

    #[test]
    fn cache_sync_drops_numeric_readonly_types() {
        let plan = plan_cache_sync(CacheSyncInputs {
            cache_json: None,
            cache_types: Some("readonly 1"),
            dist_json: None,
            dist_types: None,
        });
        assert!(plan.remove_cache_types);
        assert_eq!(plan.write_dist_types, None);
    }

    #[test]
    fn cache_sync_is_noop_without_cache_files() {
        let plan = plan_cache_sync(CacheSyncInputs {
            cache_json: None,
            cache_types: None,
            dist_json: Some("{}"),
            dist_types: None,
        });
        assert_eq!(plan, CacheSyncPlan::default());
    }
}
