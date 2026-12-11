pub mod fetch;
pub mod load;
pub mod write;

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use mastra_contracts::provider_registry_port::{Registry, merge, models_dev, netlify};

use fetch::{fetch_gateway, fetch_mastra};
use load::load_registry;
use write::write_registry_files;

pub const MODELS_DEV_URL: &str = "https://models.dev/api.json";
pub const NETLIFY_URL: &str = "https://api.netlify.com/api/v1/ai-gateway/providers";
pub const REFRESH_INTERVAL: Duration = Duration::from_secs(60 * 60);
const MAX_DATE_MS: u128 = 8_640_000_000_000_000;

pub struct MastraConfig {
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

pub struct Targets {
    pub global_json: PathBuf,
    pub global_types: PathBuf,
    pub dist_json: PathBuf,
    pub dist_types: PathBuf,
    pub refresh_time: PathBuf,
    pub registry_candidates: Vec<PathBuf>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    SkippedGatewayFailed,
    Written { refresh_time_saved: bool },
}

#[derive(Debug)]
pub enum SyncError {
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

pub async fn sync_once(
    client: &reqwest::Client,
    upstreams: &Upstreams,
    targets: &Targets,
) -> Result<Outcome, SyncError> {
    let models_dev = fetch_gateway(
        client,
        &upstreams.models_dev_url,
        models_dev::fetch_providers,
    )
    .await;
    let netlify = fetch_gateway(client, &upstreams.netlify_url, netlify::fetch_providers).await;
    let mastra = if let Some(config) = &upstreams.mastra {
        let dist_registry = load_registry(&targets.registry_candidates);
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

#[derive(Debug, PartialEq, Eq)]
pub enum StoredRefresh {
    Missing,
    Invalid,
    At(i64),
    ReadFailed,
}

pub async fn read_refresh_time(path: &Path) -> StoredRefresh {
    match tokio::fs::read_to_string(path).await {
        Ok(text) => parse_js_int(text.trim()).map_or(StoredRefresh::Invalid, StoredRefresh::At),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => StoredRefresh::Missing,
        Err(_) => StoredRefresh::ReadFailed,
    }
}

pub async fn save_refresh_time(path: &Path, millis: i64) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        tokio::fs::create_dir_all(dir).await?;
    }
    tokio::fs::write(path, millis.to_string()).await
}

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

pub fn auto_refresh_enabled(
    offline: Option<&str>,
    auto_refresh: Option<&str>,
    dev: Option<&str>,
) -> bool {
    let offline = matches!(offline, Some("true" | "1"));
    let dev = matches!(dev, Some("true" | "1"));
    !offline && dev && auto_refresh != Some("false")
}

pub async fn run_auto_refresh(
    client: &reqwest::Client,
    upstreams: &Upstreams,
    targets: &Targets,
    interval: Duration,
    mut on_written: impl FnMut(),
) {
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
