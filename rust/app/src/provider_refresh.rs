//! Live provider-registry refresh: the HTTP, filesystem and timer effects around
//! `mastra_contracts::registry_refresh`, mirroring `syncGateways`, `startAutoRefresh` and
//! `syncGlobalCacheToLocal` in `@mastra/core`. Every decision is made by the planner.

use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use mastra_contracts::models_dev::models_dev_catalog;
use mastra_contracts::provider_merge::{GatewayFetch, MergedRegistry, merge_gateway_fetches};
use mastra_contracts::registry_refresh::{
    CacheSyncInputs, MASTRA_GATEWAY, MODELS_DEV_GATEWAY, NETLIFY_GATEWAY, REFRESH_INTERVAL_MS,
    StampRead, initial_sync_due, mastra_gateway_enabled, mastra_providers, mastra_v2_models,
    models_dev_url, netlify_providers, netlify_providers_url, parse_stamp, plan_cache_sync,
    registry_artifacts, retry_delay, should_autostart, stamp_text, v1_models_from_registry,
};
use serde_json::{Map, Value};

const DEFAULT_GATEWAY_URL: &str = "https://gateway-api.mastra.ai";
const GATEWAY_TIMEOUT: Duration = Duration::from_secs(10);
const V2_KEY_PREFIXES: [&str; 2] = ["msk-gateway-", "mskv2_"];

/// Where a refresh reads and writes: the global cache and the package `dist` directory.
#[derive(Debug, Clone)]
pub struct RefreshDirs {
    pub cache_dir: PathBuf,
    pub dist_dir: PathBuf,
}

impl RefreshDirs {
    fn cache_json(&self) -> PathBuf {
        self.cache_dir.join("provider-registry.json")
    }

    fn cache_types(&self) -> PathBuf {
        self.cache_dir.join("provider-types.generated.d.ts")
    }

    fn stamp(&self) -> PathBuf {
        self.cache_dir.join("gateway-refresh-time")
    }

    fn dist_json(&self) -> PathBuf {
        self.dist_dir.join("provider-registry.json")
    }

    fn dist_types(&self) -> PathBuf {
        self.dist_dir
            .join("llm")
            .join("model")
            .join("provider-types.generated.d.ts")
    }
}

/// Gateway settings the refresh reads: `MASTRA_GATEWAY_URL`, `MASTRA_GATEWAY_API_KEY`,
/// `MASTRA_GATEWAY_VERSION`.
#[derive(Debug, Clone)]
pub struct GatewayEnv {
    base_url: String,
    api_key: Option<String>,
    v2: bool,
}

impl GatewayEnv {
    #[must_use]
    pub fn from_env() -> Self {
        let raw = launch_environment::var("MASTRA_GATEWAY_URL").unwrap_or_else(|| DEFAULT_GATEWAY_URL.to_owned());
        let api_key = launch_environment::var("MASTRA_GATEWAY_API_KEY");
        let v2 = launch_environment::var("MASTRA_GATEWAY_VERSION").is_some_and(|version| version == "v2")
            || api_key
                .as_deref()
                .is_some_and(|key| V2_KEY_PREFIXES.iter().any(|prefix| key.starts_with(prefix)));
        Self {
            base_url: normalize_base_url(&raw),
            api_key,
            v2,
        }
    }
}

/// Strip trailing slashes and a `/v1` suffix, so `{base}/v1/models` is well formed.
fn normalize_base_url(raw: &str) -> String {
    raw.trim_end_matches('/')
        .trim_end_matches("/v1")
        .trim_end_matches('/')
        .to_owned()
}

/// The outcome of one refresh. A failed gateway writes nothing, as in the original.
#[derive(Debug, PartialEq, Eq)]
pub enum RefreshOutcome {
    Written,
    Skipped { failed_gateways: Vec<String> },
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| i64::try_from(elapsed.as_millis()).unwrap_or(i64::MAX))
}

fn gateway(gateway_id: &str, enabled: bool, providers: Option<Map<String, Value>>) -> GatewayFetch {
    GatewayFetch {
        gateway_id: gateway_id.to_owned(),
        enabled,
        providers,
        attachment: None,
        temperature: None,
        structured_output: None,
        reasoning: None,
    }
}

async fn get_json(client: &reqwest::Client, url: &str) -> Result<Value, String> {
    let response = client.get(url).send().await.map_err(|error| error.to_string())?;
    if !response.status().is_success() {
        return Err(format!("{url} responded {}", response.status()));
    }
    response.json().await.map_err(|error| error.to_string())
}

async fn mastra_v2_fetch(
    client: &reqwest::Client,
    base_url: &str,
    api_key: &str,
) -> Result<Vec<String>, String> {
    let response = client
        .get(format!("{base_url}/v1/models"))
        .bearer_auth(api_key)
        .timeout(GATEWAY_TIMEOUT)
        .send()
        .await
        .map_err(|error| error.to_string())?;
    let status = response.status().as_u16();
    let body = response.text().await.map_err(|error| error.to_string())?;
    mastra_v2_models(status, &body).map_err(|error| error.to_string())
}

/// `fetchProviders` with `fetchProvidersFromGateways`' retry policy: up to three attempts,
/// sleeping between them. `None` when every attempt failed.
async fn with_retries<T, F, Fut>(mut attempt: F) -> Option<T>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Result<T, String>>,
{
    let mut failed_attempt = 1;
    loop {
        match attempt().await {
            Ok(value) => return Some(value),
            Err(error) => {
                tracing::debug!(%error, failed_attempt, "provider gateway fetch failed");
                let delay = retry_delay(failed_attempt)?;
                tokio::time::sleep(delay).await;
                failed_attempt += 1;
            }
        }
    }
}

async fn fetch_gateways(client: &reqwest::Client, env: &GatewayEnv) -> Vec<GatewayFetch> {
    let models_dev = with_retries(|| async move {
        let value = get_json(client, models_dev_url()).await?;
        models_dev_catalog(&value).map_err(|error| error.to_string())
    })
    .await;
    let mut fetches = Vec::with_capacity(3);
    fetches.push(match models_dev {
        Some(catalog) => GatewayFetch {
            gateway_id: MODELS_DEV_GATEWAY.to_owned(),
            enabled: true,
            providers: Some(catalog.providers),
            attachment: Some(catalog.attachment),
            temperature: Some(catalog.temperature),
            structured_output: Some(catalog.structured_output),
            reasoning: Some(catalog.reasoning),
        },
        None => gateway(MODELS_DEV_GATEWAY, true, None),
    });

    let netlify = with_retries(|| async move {
        let value = get_json(client, netlify_providers_url()).await?;
        netlify_providers(&value).map_err(|error| error.to_string())
    })
    .await;
    fetches.push(gateway(NETLIFY_GATEWAY, true, netlify));

    let Some(api_key) = env
        .api_key
        .as_deref()
        .filter(|key| mastra_gateway_enabled(Some(key)))
    else {
        fetches.push(gateway(MASTRA_GATEWAY, false, None));
        return fetches;
    };
    let mastra = if env.v2 {
        with_retries(|| mastra_v2_fetch(client, &env.base_url, api_key))
            .await
            .map(|models| mastra_providers(models, None))
    } else {
        let bundled = factory_turn::models_dev::all_providers()
            .cloned()
            .unwrap_or_default();
        let (models, dates) = v1_models_from_registry(&bundled);
        Some(mastra_providers(models, dates))
    };
    fetches.push(gateway(MASTRA_GATEWAY, true, mastra));
    fetches
}

/// Write a registry JSON, its types, and its capability files, as `writeRegistryFiles` does.
async fn write_registry(
    json_path: &Path,
    json: &str,
    types_path: &Path,
    types: &str,
    capabilities_dir: &Path,
    capabilities: &[(String, String)],
) -> io::Result<()> {
    for path in [json_path, types_path] {
        if let Some(parent) = path.parent() {
            tokio::fs::create_dir_all(parent).await?;
        }
    }
    atomic_write(json_path, json).await?;
    atomic_write(types_path, types).await?;
    match tokio::fs::remove_dir_all(capabilities_dir).await {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    if !capabilities.is_empty() {
        tokio::fs::create_dir_all(capabilities_dir).await?;
        for (name, contents) in capabilities {
            atomic_write(&capabilities_dir.join(name), contents).await?;
        }
    }
    Ok(())
}

/// Write to a sibling temporary file, then rename over `path`.
async fn atomic_write(path: &Path, contents: &str) -> io::Result<()> {
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(format!(".{}.tmp", std::process::id()));
    let tmp = PathBuf::from(tmp);
    tokio::fs::write(&tmp, contents).await?;
    tokio::fs::rename(&tmp, path).await
}

async fn read_optional(path: &Path) -> io::Result<Option<String>> {
    match tokio::fs::read_to_string(path).await {
        Ok(text) => Ok(Some(text)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

/// One `syncGateways` pass: fetch every gateway, and write the cache and `dist` only when all
/// enabled gateways succeeded. The timestamp is saved last, as in the original.
///
/// # Errors
/// Returns an I/O error when a `dist` write, or the timestamp write, fails. A failed cache
/// write is only logged, as the original does.
pub async fn refresh_once(
    client: &reqwest::Client,
    dirs: &RefreshDirs,
    env: &GatewayEnv,
) -> io::Result<RefreshOutcome> {
    let fetches = fetch_gateways(client, env).await;
    let merged: MergedRegistry = merge_gateway_fetches(fetches).map_err(io::Error::other)?;
    if !merged.failed_gateways.is_empty() {
        return Ok(RefreshOutcome::Skipped {
            failed_gateways: merged.failed_gateways,
        });
    }
    let artifacts = registry_artifacts(&merged).map_err(io::Error::other)?;

    let cache = write_registry(
        &dirs.cache_json(),
        &artifacts.cache_json,
        &dirs.cache_types(),
        &artifacts.types,
        &dirs.cache_dir.join("capabilities"),
        &artifacts.capabilities,
    )
    .await;
    if let Err(error) = cache {
        tracing::warn!(%error, "[GatewayRegistry] Failed to write to global cache");
    }

    write_registry(
        &dirs.dist_json(),
        &artifacts.dist_json,
        &dirs.dist_types(),
        &artifacts.types,
        &dirs.dist_dir.join("capabilities"),
        &artifacts.capabilities,
    )
    .await?;
    tokio::fs::create_dir_all(&dirs.cache_dir).await?;
    tokio::fs::write(dirs.stamp(), stamp_text(now_ms())).await?;
    Ok(RefreshOutcome::Written)
}

/// `syncGlobalCacheToLocal`: copy the cache into `dist` when it differs, drop a cache JSON that
/// does not parse, and drop a cache `.d.ts` with numeric `readonly` entries. Returns whether the
/// cache JSON failed to parse, which suppresses the initial refresh.
///
/// # Errors
/// Returns an I/O error when a read, write or removal fails.
pub async fn sync_cache_to_dist(dirs: &RefreshDirs) -> io::Result<bool> {
    let cache_json = read_optional(&dirs.cache_json()).await?;
    let cache_types = read_optional(&dirs.cache_types()).await?;
    let dist_json = read_optional(&dirs.dist_json()).await?;
    let dist_types = read_optional(&dirs.dist_types()).await?;
    let plan = plan_cache_sync(CacheSyncInputs {
        cache_json: cache_json.as_deref(),
        cache_types: cache_types.as_deref(),
        dist_json: dist_json.as_deref(),
        dist_types: dist_types.as_deref(),
    });
    let cache_failed = plan.remove_cache_json;
    if plan.ensure_dirs {
        tokio::fs::create_dir_all(dirs.dist_types().parent().unwrap_or(&dirs.dist_dir)).await?;
    }
    if let Some(json) = &plan.write_dist_json {
        atomic_write(&dirs.dist_json(), json).await?;
    }
    if plan.remove_cache_json {
        remove_if_exists(&dirs.cache_json()).await?;
    }
    if let Some(types) = &plan.write_dist_types {
        atomic_write(&dirs.dist_types(), types).await?;
    }
    if plan.remove_cache_types {
        remove_if_exists(&dirs.cache_types()).await?;
    }
    Ok(cache_failed)
}

async fn remove_if_exists(path: &Path) -> io::Result<()> {
    match tokio::fs::remove_file(path).await {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

async fn refresh_logged(client: &reqwest::Client, dirs: &RefreshDirs, env: &GatewayEnv) {
    match refresh_once(client, dirs, env).await {
        Ok(RefreshOutcome::Written) => {}
        Ok(RefreshOutcome::Skipped { failed_gateways }) => {
            tracing::warn!(?failed_gateways, "provider registry refresh skipped");
        }
        Err(error) => tracing::warn!(%error, "provider registry refresh failed"),
    }
}

/// `startAutoRefresh`: at load, sync the cache to `dist`, run an initial refresh when the stamp
/// is stale, then refresh every hour. Returns `None` when the environment disables it.
#[must_use]
pub fn start_auto_refresh(
    client: reqwest::Client,
    dirs: RefreshDirs,
    env: GatewayEnv,
) -> Option<tokio::task::JoinHandle<()>> {
    let mastra_dev = launch_environment::var("MASTRA_DEV");
    let mastra_offline = launch_environment::var("MASTRA_OFFLINE");
    let auto_refresh = launch_environment::var("MASTRA_AUTO_REFRESH_PROVIDERS");
    if !should_autostart(
        mastra_dev.as_deref(),
        mastra_offline.as_deref(),
        auto_refresh.as_deref(),
    ) {
        return None;
    }
    Some(tokio::spawn(async move {
        let cache_failed = match sync_cache_to_dist(&dirs).await {
            Ok(failed) => failed,
            Err(error) => {
                tracing::warn!(%error, "provider registry cache sync failed");
                false
            }
        };
        let stamp = match read_optional(&dirs.stamp()).await {
            Ok(text) => text.as_deref().map_or(StampRead::Missing, parse_stamp),
            Err(error) => {
                tracing::warn!(%error, "provider registry stamp unreadable");
                StampRead::Unparseable
            }
        };
        if initial_sync_due(stamp, cache_failed, now_ms()) {
            refresh_logged(&client, &dirs, &env).await;
        }
        let period = Duration::from_millis(u64::try_from(REFRESH_INTERVAL_MS).unwrap_or(0));
        let mut interval = tokio::time::interval_at(tokio::time::Instant::now() + period, period);
        loop {
            interval.tick().await;
            refresh_logged(&client, &dirs, &env).await;
        }
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base_url_drops_trailing_slashes_and_v1() {
        assert_eq!(normalize_base_url("https://gw.example/v1/"), "https://gw.example");
        assert_eq!(normalize_base_url("https://gw.example//"), "https://gw.example");
        assert_eq!(normalize_base_url(DEFAULT_GATEWAY_URL), DEFAULT_GATEWAY_URL);
    }

    #[test]
    fn tmp_path_is_a_sibling_of_the_target() {
        let tmp = {
            let mut name = Path::new("/d/provider-registry.json").as_os_str().to_owned();
            name.push(".1.tmp");
            PathBuf::from(name)
        };
        assert_eq!(tmp.parent(), Some(Path::new("/d")));
    }

    #[tokio::test]
    async fn sync_copies_a_valid_cache_into_dist_and_drops_an_unparseable_cache() {
        let root = tempfile::tempdir().expect("tempdir");
        let dirs = RefreshDirs {
            cache_dir: root.path().join("cache"),
            dist_dir: root.path().join("dist"),
        };
        tokio::fs::create_dir_all(&dirs.cache_dir).await.expect("cache dir");
        tokio::fs::write(dirs.cache_json(), r#"{"providers":{},"version":"1.0.0"}"#)
            .await
            .expect("cache json");
        let failed = sync_cache_to_dist(&dirs).await.expect("sync");
        assert!(!failed);
        let copied = tokio::fs::read_to_string(dirs.dist_json()).await.expect("dist json");
        assert_eq!(copied, r#"{"providers":{},"version":"1.0.0"}"#);

        tokio::fs::write(dirs.cache_json(), "not json").await.expect("corrupt cache");
        let failed = sync_cache_to_dist(&dirs).await.expect("sync");
        assert!(failed);
        assert!(!dirs.cache_json().exists());
        let kept = tokio::fs::read_to_string(dirs.dist_json()).await.expect("dist json kept");
        assert_eq!(kept, r#"{"providers":{},"version":"1.0.0"}"#);
    }
}
