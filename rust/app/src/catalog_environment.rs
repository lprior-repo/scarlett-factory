//! Detect how the original was launched, from the launch environment and the app data directory.

use std::env;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use crate::launch_environment;

/// What the original serves from the model catalog.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CatalogState {
    /// No credentials are configured and no auth file exists: the catalog is empty.
    Uncredentialed,
    /// A gateway key is configured: the bundled gateway catalog is listed as keyed.
    GatewayKey,
    /// A platform deployment is configured: the catalog lists no models.
    Deployment,
    /// The v2 gateway is selected without a key: every model catalog read fails.
    GatewayV2NoKey,
    /// Only stored API keys are configured: the offline catalog lists no models, so the unscoped
    /// catalog is served as uncredentialed. Provider inventory keeps reporting these keys as
    /// unavailable natively.
    StoredApiKeysOnly,
    /// The launch configuration is not answered natively.
    Unavailable,
}

impl CatalogState {
    pub(crate) fn serves_models(self) -> bool {
        self != Self::Unavailable
    }
}

/// Launch configuration is read once at boot, as the original keeps it in memory. The auth file is
/// checked on every call, because the original reads it when a model catalog request arrives.
pub(crate) fn catalog_state() -> CatalogState {
    if env::args_os().nth(1).is_some() {
        return CatalogState::Unavailable;
    }
    let deployment = launch_environment::var("MASTRA_DEPLOYMENT_ID").is_some();
    let key = launch_environment::var("MASTRA_GATEWAY_API_KEY").is_some();
    let v2 = launch_environment::var("MASTRA_GATEWAY_VERSION").as_deref() == Some("v2");
    match (deployment, key, v2) {
        (true, false, false) => CatalogState::Deployment,
        (false, true, false) => CatalogState::GatewayKey,
        (false, false, true) => CatalogState::GatewayV2NoKey,
        (false, false, false) if no_auth_credentials() => CatalogState::Uncredentialed,
        (false, false, false) if stored_api_keys_only() => CatalogState::StoredApiKeysOnly,
        _ => CatalogState::Unavailable,
    }
}

/// The original's `getAppDataDir()`: `MASTRA_APP_DATA_DIR`, else `XDG_DATA_HOME/mastracode`, else
/// `$HOME/.local/share/mastracode`. A missing file or an empty JSON object holds no credentials, so
/// the state stays native. Any other content may serve credentials, so it is not answered natively.
fn no_auth_credentials() -> bool {
    app_data_dir().is_some_and(|dir| auth_file_holds_no_credentials(&dir.join("auth.json")))
}

fn app_data_dir() -> Option<PathBuf> {
    nonempty_launch_path("MASTRA_APP_DATA_DIR")
        .or_else(|| nonempty_launch_path("XDG_DATA_HOME").map(|path| path.join("mastracode")))
        .or_else(|| nonempty_launch_path("HOME").map(|path| path.join(".local/share/mastracode")))
}

fn nonempty_launch_path(name: &str) -> Option<PathBuf> {
    launch_environment::var(name)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

fn stored_api_keys_only() -> bool {
    app_data_dir().is_some_and(|dir| auth_file_holds_only_stored_api_keys(&dir.join("auth.json")))
}

fn auth_file_holds_no_credentials(path: &Path) -> bool {
    match std::fs::read(path) {
        Ok(bytes) => serde_json::from_slice::<serde_json::Map<String, serde_json::Value>>(&bytes)
            .is_ok_and(|entries| entries.is_empty()),
        Err(error) => error.kind() == ErrorKind::NotFound,
    }
}

fn auth_file_holds_only_stored_api_keys(path: &Path) -> bool {
    std::fs::read(path)
        .ok()
        .and_then(|bytes| {
            serde_json::from_slice::<serde_json::Map<String, serde_json::Value>>(&bytes).ok()
        })
        .is_some_and(|entries| {
            !entries.is_empty()
                && entries
                    .iter()
                    .all(|(key, value)| is_stored_api_key_entry(key, value))
        })
}

fn is_stored_api_key_entry(key: &str, value: &serde_json::Value) -> bool {
    key.strip_prefix("apikey:")
        .is_some_and(|provider| !provider.is_empty())
        && value.get("type").and_then(serde_json::Value::as_str) == Some("api_key")
        && value
            .get("key")
            .and_then(serde_json::Value::as_str)
            .is_some_and(|key| !key.trim().is_empty())
}
