use std::env;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use crate::launch_environment;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CatalogState {
    Uncredentialed,
    GatewayKey,
    Deployment,
    GatewayV2NoKey,
    StoredApiKeysOnly,
    Unavailable,
}

impl CatalogState {
    pub(crate) fn serves_models(self) -> bool {
        self != Self::Unavailable
    }
}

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

pub(crate) fn server_gateway_key() -> bool {
    launch_environment::var("MASTRA_GATEWAY_API_KEY")
        .is_some_and(|key| !key.is_empty())
        || app_data_dir().is_some_and(|dir| auth_file_holds_gateway_key(&dir.join("auth.json")))
}

fn no_auth_credentials() -> bool {
    app_data_dir().is_some_and(|dir| auth_file_holds_no_credentials(&dir.join("auth.json")))
}

pub(crate) fn app_data_dir() -> Option<PathBuf> {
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

fn auth_file_holds_gateway_key(path: &Path) -> bool {
    std::fs::read(path)
        .ok()
        .and_then(|bytes| auth_entries(&bytes))
        .is_some_and(|entries| {
            entries
                .get("apikey:mastra-gateway")
                .is_some_and(|value| is_stored_api_key_entry("apikey:mastra-gateway", value))
        })
}

fn auth_file_holds_no_credentials(path: &Path) -> bool {
    match std::fs::read(path) {
        Ok(bytes) => auth_entries(&bytes).is_some_and(|entries| {
            entries
                .iter()
                .all(|(key, value)| is_empty_stored_api_key_entry(key, value))
        }),
        Err(error) => error.kind() == ErrorKind::NotFound,
    }
}

fn auth_file_holds_only_stored_api_keys(path: &Path) -> bool {
    std::fs::read(path)
        .ok()
        .and_then(|bytes| auth_entries(&bytes))
        .is_some_and(|entries| {
            entries.iter().all(|(key, value)| {
                is_stored_api_key_entry(key, value) || is_empty_stored_api_key_entry(key, value)
            }) && entries
                .iter()
                .any(|(key, value)| is_stored_api_key_entry(key, value))
        })
}

fn auth_entries(bytes: &[u8]) -> Option<serde_json::Map<String, serde_json::Value>> {
    serde_json::from_slice(bytes).ok()
}

fn is_stored_api_key_entry(key: &str, value: &serde_json::Value) -> bool {
    api_key_secret(key, value).is_some_and(|secret| !secret.is_empty())
}

fn is_empty_stored_api_key_entry(key: &str, value: &serde_json::Value) -> bool {
    api_key_secret(key, value).is_some_and(str::is_empty)
}

fn api_key_secret<'a>(key: &str, value: &'a serde_json::Value) -> Option<&'a str> {
    let provider = key.strip_prefix("apikey:")?;
    if provider.is_empty()
        || value.get("type").and_then(serde_json::Value::as_str) != Some("api_key")
    {
        return None;
    }
    value.get("key").and_then(serde_json::Value::as_str)
}
