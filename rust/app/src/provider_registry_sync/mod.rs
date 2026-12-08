//! Provider registry refresh, mirroring `GatewayRegistry.syncGateways` and `startAutoRefresh`
//! (provider-registry-B9YvVrng.js:25218-25331). Fetches both gateways, writes the registry files, and stamps the refresh time.

pub mod fetch;
pub mod write;

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use mastra_contracts::provider_registry::{Registry, merge, models_dev, netlify};

use fetch::{fetch_gateway, fetch_mastra};
use write::write_registry_files;

/// Upstream URLs of the two gateways the original fetches (netlify-BT7R5zDf.js:53914 and :54169).
pub const MODELS_DEV_URL: &str = "https://models.dev/api.json";
pub const NETLIFY_URL: &str = "https://api.netlify.com/api/v1/ai-gateway/providers";
/// Default auto-refresh interval, `startAutoRefresh(intervalMs = 36e5)`.
pub const REFRESH_INTERVAL: Duration = Duration::from_secs(60 * 60);
/// `Date` range limit in milliseconds; a time-file value outside it is an invalid date.
const MAX_DATE_MS: u128 = 8_640_000_000_000_000;

/// The Mastra gateway's inputs, read from `MASTRA_GATEWAY_API_KEY`, `MASTRA_GATEWAY_VERSION` and `MASTRA_GATEWAY_URL`.
/// `None` in [`Upstreams::mastra`] means the gateway is not enabled, as `shouldEnableGateway` is false without a key.
pub struct MastraConfig {
    /// Non-empty; an empty key does not enable the gateway.
    pub key: String,
    pub version: Option<String>,
    pub base_url: Option<String>,
}

pub struct Upstreams {
    pub models_dev_url: String,
    pub netlify_url: String,
    pub mastra: Option<MastraConfig>,
}

impl Upstreams {
    /// The production upstreams, with the Mastra gateway enabled from the environment.
    pub fn from_env() -> Self {
        let key = std::env::var("MASTRA_GATEWAY_API_KEY")
            .ok()
            .filter(|key| !key.is_empty());
        Self {
            mastra: key.map(|key| MastraConfig {
                key,
                version: std::env::var("MASTRA_GATEWAY_VERSION").ok(),
                base_url: std::env::var("MASTRA_GATEWAY_URL").ok(),
            }),
            ..Self::default()
        }
    }
}

impl Default for Upstreams {
    fn default() -> Self {
        Self {
            models_dev_url: MODELS_DEV_URL.to_owned(),
            netlify_url: NETLIFY_URL.to_owned(),
            mastra: None,
        }
    }
}

/// Where a sync writes. `global_*` is the shared cache (`~/.cache/mastra`), `dist_*` the installed package's `dist/`.
pub struct Targets {
    pub global_json: PathBuf,
    pub global_types: PathBuf,
    pub dist_json: PathBuf,
    pub dist_types: PathBuf,
    pub refresh_time: PathBuf,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// A gateway failed every attempt; nothing was written and the refresh time is untouched.
    SkippedGatewayFailed,
    /// Files were written. The in-memory caches reset here; `refresh_time_saved` is false when the stamp could not be written.
    Written { refresh_time_saved: bool },
}

#[derive(Debug)]
pub enum SyncError {
    /// A dist write failure propagates; the global cache write only warns.
    DistWrite(std::io::Error),
}

impl std::fmt::Display for SyncError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::DistWrite(error) => write!(f, "writing the dist registry failed: {error}"),
        }
    }
}

impl std::error::Error for SyncError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::DistWrite(error) => Some(error),
        }
    }
}

/// One `syncGateways` pass: fetch the gateways in the original's order, merge, write, then stamp the refresh time.
/// Any enabled gateway that fails every attempt skips the whole write.
pub async fn sync_once(
    client: &reqwest::Client,
    upstreams: &Upstreams,
    targets: &Targets,
) -> Result<Outcome, SyncError> {
    // Sequential, as `fetchProvidersFromGateways`' `for..of` loop: a failed gateway does not stop the next one's attempts.
    let models_dev = fetch_gateway(
        client,
        &upstreams.models_dev_url,
        models_dev::fetch_providers,
    )
    .await;
    let netlify = fetch_gateway(client, &upstreams.netlify_url, netlify::fetch_providers).await;
    let mastra = if let Some(config) = &upstreams.mastra {
        let dist_registry = read_dist_registry(&targets.dist_json).await;
        Some(fetch_mastra(client, config, dist_registry.as_ref()).await)
    } else {
        None
    };
    let (Some(models_dev), Some(netlify)) = (models_dev, netlify) else {
        return Ok(Outcome::SkippedGatewayFailed);
    };
    let mut gateways = vec![models_dev, netlify];
    match mastra {
        Some(Some(gateway)) => gateways.push(gateway),
        Some(None) => return Ok(Outcome::SkippedGatewayFailed),
        None => {}
    }
    write_all(targets, merge(gateways)).await
}

/// The dist registry the original's `loadRegistry` reads. A missing or unparseable file is `None`, where the original
/// falls back to its static registry.
async fn read_dist_registry(path: &Path) -> Option<serde_json::Value> {
    let bytes = tokio::fs::read(path).await.ok()?;
    serde_json::from_slice(&bytes).ok()
}

async fn write_all(targets: &Targets, registry: Registry) -> Result<Outcome, SyncError> {
    if let Err(error) =
        write_registry_files(&targets.global_json, &targets.global_types, &registry, true).await
    {
        eprintln!("[GatewayRegistry] Failed to write to global cache: {error}");
    }
    write_registry_files(&targets.dist_json, &targets.dist_types, &registry, false)
        .await
        .map_err(SyncError::DistWrite)?;
    let refresh_time_saved = save_refresh_time(&targets.refresh_time, now_millis())
        .await
        .is_ok();
    Ok(Outcome::Written { refresh_time_saved })
}

/// The stored refresh time, as `getLastRefreshTimeFromDisk` reads it.
#[derive(Debug, PartialEq, Eq)]
pub enum StoredRefresh {
    Missing,
    /// Present but not a valid date (`parseInt` gave NaN); the original neither syncs nor fails.
    Invalid,
    At(i64),
    /// Reading failed; the original disables auto-refresh for the process.
    ReadFailed,
}

pub async fn read_refresh_time(path: &Path) -> StoredRefresh {
    match tokio::fs::read_to_string(path).await {
        Ok(text) => parse_js_int(text.trim()).map_or(StoredRefresh::Invalid, StoredRefresh::At),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => StoredRefresh::Missing,
        Err(_) => StoredRefresh::ReadFailed,
    }
}

/// Writes the stamp as decimal milliseconds with no trailing newline, as `saveLastRefreshTimeToDisk` does.
pub async fn save_refresh_time(path: &Path, millis: i64) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        tokio::fs::create_dir_all(dir).await?;
    }
    tokio::fs::write(path, millis.to_string()).await
}

/// JavaScript `parseInt(text, 10)` for the stamp, with NaN and out-of-`Date`-range values as `None`.
fn parse_js_int(text: &str) -> Option<i64> {
    let (negative, digits) = match text.as_bytes().first() {
        Some(b'-') => (true, &text[1..]),
        Some(b'+') => (false, &text[1..]),
        _ => (false, text),
    };
    let len = digits.bytes().take_while(u8::is_ascii_digit).count();
    if len == 0 {
        return None;
    }
    let magnitude: u128 = digits[..len].parse().ok()?;
    if magnitude > MAX_DATE_MS {
        return None;
    }
    let value = i64::try_from(magnitude).ok()?;
    Some(if negative { -value } else { value })
}

fn now_millis() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| {
            i64::try_from(elapsed.as_millis()).unwrap_or(i64::MAX)
        })
}

/// `getPackageRoot()` (provider-registry-B9YvVrng.js:24800): the directory of `@mastra/core/package.json` as Node's
/// `createRequire(...).resolve` finds it from `start`, or the working directory when that resolution throws.
/// Node takes the first ancestor `node_modules/@mastra/core` whose `package.json` exists, and fails when `exports`
/// does not expose `./package.json`.
pub fn package_root(start: &Path) -> PathBuf {
    let resolved = start.ancestors().find_map(|dir| {
        let root = dir.join("node_modules/@mastra/core");
        root.join("package.json").is_file().then_some(root)
    });
    resolved
        .filter(|root| exposes_package_json(&root.join("package.json")))
        .or_else(|| std::env::current_dir().ok())
        .unwrap_or_default()
}

fn exposes_package_json(manifest: &Path) -> bool {
    let Ok(text) = std::fs::read_to_string(manifest) else {
        return false;
    };
    let Ok(value) = serde_json::from_str::<serde_json::Value>(&text) else {
        return false;
    };
    match value.get("exports") {
        None => true,
        Some(serde_json::Value::Object(map)) => map.contains_key("./package.json"),
        Some(_) => false,
    }
}

/// `startAutoRefresh`'s gate (provider-registry-B9YvVrng.js:25282, :25331). Each argument is the raw environment value.
/// `startAutoRefresh` returns unless dynamic loading is on, which is `MASTRA_DEV`, so `MASTRA_AUTO_REFRESH_PROVIDERS=true`
/// alone does nothing outside dev.
pub fn auto_refresh_enabled(
    offline: Option<&str>,
    auto_refresh: Option<&str>,
    dev: Option<&str>,
) -> bool {
    let offline = matches!(offline, Some("true" | "1"));
    let dev = matches!(dev, Some("true" | "1"));
    !offline && dev && auto_refresh != Some("false")
}

/// `startAutoRefresh`: one immediate sync when the stored time is missing or more than `interval` old, then a sync every
/// `interval`. `on_written` runs after each written pass, the point where the original resets its in-memory caches.
/// Auto-refresh stops once a stamp cannot be read or written.
pub async fn run_auto_refresh(
    client: &reqwest::Client,
    upstreams: &Upstreams,
    targets: &Targets,
    interval: Duration,
    mut on_written: impl FnMut(),
) {
    // The ticker starts before the initial sync, as the original's `setInterval` does, so the cadence is not shifted by sync time.
    let mut ticker = tokio::time::interval_at(tokio::time::Instant::now() + interval, interval);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let stored = read_refresh_time(&targets.refresh_time).await;
    let mut cache_failed = stored == StoredRefresh::ReadFailed;
    let due = match stored {
        StoredRefresh::Missing => true,
        StoredRefresh::At(last) => {
            now_millis().saturating_sub(last)
                > i64::try_from(interval.as_millis()).unwrap_or(i64::MAX)
        }
        StoredRefresh::Invalid | StoredRefresh::ReadFailed => false,
    };
    if !cache_failed && due {
        cache_failed = sync_and_report(client, upstreams, targets, &mut on_written).await;
    }
    loop {
        ticker.tick().await;
        if cache_failed {
            return;
        }
        cache_failed = sync_and_report(client, upstreams, targets, &mut on_written).await;
    }
}

/// Runs one pass and returns true when the stamp was not saved, which stops auto-refresh.
async fn sync_and_report(
    client: &reqwest::Client,
    upstreams: &Upstreams,
    targets: &Targets,
    on_written: &mut impl FnMut(),
) -> bool {
    match sync_once(client, upstreams, targets).await {
        Ok(Outcome::Written { refresh_time_saved }) => {
            on_written();
            !refresh_time_saved
        }
        Ok(Outcome::SkippedGatewayFailed) | Err(SyncError::DistWrite(_)) => false,
    }
}
