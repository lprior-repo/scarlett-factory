use rig_reqwest::reqwest;
pub mod fetch;
pub mod write;

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use scarlett_core::contracts::provider_registry::{Registry, merge, models_dev, netlify};

use fetch::fetch_gateway;
use write::write_registry_files;

use scarlett_core::contracts::registry_refresh::{self, StampRead};
pub use scarlett_core::contracts::registry_refresh::{
    MODELS_DEV_CATALOG_URL as MODELS_DEV_URL, NETLIFY_PROVIDERS_URL as NETLIFY_URL,
};
pub const REFRESH_INTERVAL: Duration =
    Duration::from_millis(registry_refresh::REFRESH_INTERVAL_MS as u64);

pub struct Upstreams {
    pub models_dev_url: String,
    pub netlify_url: String,
}

impl Default for Upstreams {
    fn default() -> Self {
        Self {
            models_dev_url: MODELS_DEV_URL.to_owned(),
            netlify_url: NETLIFY_URL.to_owned(),
        }
    }
}

pub struct Targets {
    pub global_json: PathBuf,
    pub global_types: PathBuf,
    pub dist_json: PathBuf,
    pub dist_types: PathBuf,
    pub refresh_time: PathBuf,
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
    let (Some(models_dev), Some(netlify)) = (models_dev, netlify) else {
        return Ok(Outcome::SkippedGatewayFailed);
    };
    write_all(targets, merge(vec![models_dev, netlify])).await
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
        Ok(text) => match registry_refresh::parse_stamp(&text) {
            StampRead::At(time) => StoredRefresh::At(time),
            StampRead::Missing => StoredRefresh::Missing,
            StampRead::Unparseable => StoredRefresh::Invalid,
        },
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

fn now_millis() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| {
            i64::try_from(elapsed.as_millis()).unwrap_or(i64::MAX)
        })
}

pub fn auto_refresh_enabled(
    offline: Option<&str>,
    auto_refresh: Option<&str>,
    dev: Option<&str>,
) -> bool {
    registry_refresh::should_autostart(dev, offline, auto_refresh)
}

pub async fn run_auto_refresh(
    client: &reqwest::Client,
    upstreams: &Upstreams,
    targets: &Targets,
    interval: Duration,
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
        cache_failed = sync_and_report(client, upstreams, targets).await;
    }
    loop {
        ticker.tick().await;
        if cache_failed {
            return;
        }
        cache_failed = sync_and_report(client, upstreams, targets).await;
    }
}

async fn sync_and_report(
    client: &reqwest::Client,
    upstreams: &Upstreams,
    targets: &Targets,
) -> bool {
    match sync_once(client, upstreams, targets).await {
        Ok(Outcome::Written { refresh_time_saved }) => !refresh_time_saved,
        Ok(Outcome::SkippedGatewayFailed) | Err(SyncError::DistWrite(_)) => false,
    }
}
