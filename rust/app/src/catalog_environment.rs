//! Detect how the original was launched, from process environment and local configuration files.

use std::collections::HashMap;
use std::env;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

/// What the original serves from the model catalog, fixed when it boots.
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
    /// The launch configuration is not answered natively.
    Unavailable,
}

impl CatalogState {
    pub(crate) fn serves_models(self) -> bool {
        self != Self::Unavailable
    }
}

/// The original reads local configuration once at boot and keeps it in memory, so files that
/// appear later do not change what it serves.
pub(crate) async fn catalog_state(repo_root: &Path) -> CatalogState {
    if env::args_os().nth(1).is_some() {
        return CatalogState::Unavailable;
    }
    let Some(root) = absolute_root(repo_root) else {
        return CatalogState::Unavailable;
    };
    let Some(dotenv) = dotenv_values(&root).await else {
        return CatalogState::Unavailable;
    };
    let deployment = setting("MASTRA_DEPLOYMENT_ID", &dotenv).is_some();
    let key = setting("MASTRA_GATEWAY_API_KEY", &dotenv).is_some();
    let v2 = setting("MASTRA_GATEWAY_VERSION", &dotenv).as_deref() == Some("v2");
    match (deployment, key, v2) {
        (true, false, false) => CatalogState::Deployment,
        (false, true, false) => CatalogState::GatewayKey,
        (false, false, true) => CatalogState::GatewayV2NoKey,
        (false, false, false) if no_configuration_files(&root).await => {
            CatalogState::Uncredentialed
        }
        _ => CatalogState::Unavailable,
    }
}

/// Process environment wins over the dotenv files, as with the original's dotenv loading.
fn setting(name: &str, dotenv: &HashMap<String, String>) -> Option<String> {
    env::var_os(name)
        .map(|value| value.to_string_lossy().into_owned())
        .or_else(|| dotenv.get(name).cloned())
}

/// Later files override earlier ones; a file that exists but cannot be read is unknown.
async fn dotenv_values(root: &Path) -> Option<HashMap<String, String>> {
    let mut values = HashMap::new();
    for path in dotenv_paths(root) {
        match tokio::fs::read_to_string(&path).await {
            Ok(content) => values.extend(parse_dotenv(&content)),
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(_) => return None,
        }
    }
    Some(values)
}

fn parse_dotenv(content: &str) -> impl Iterator<Item = (String, String)> + '_ {
    content.lines().filter_map(|line| {
        let line = line.trim();
        if line.starts_with('#') {
            return None;
        }
        let line = line.strip_prefix("export ").unwrap_or(line);
        let (key, value) = line.split_once('=')?;
        let value = value.trim();
        let value = match value.chars().next() {
            Some(quote @ ('"' | '\'')) => value
                .strip_prefix(quote)
                .and_then(|rest| rest.strip_suffix(quote))
                .unwrap_or(value),
            _ => value.split(" #").next().unwrap_or(value).trim_end(),
        };
        Some((key.trim().to_owned(), value.to_owned()))
    })
}

async fn no_configuration_files(root: &Path) -> bool {
    if app_data_dir(root).is_none() {
        return false;
    }
    for path in dotenv_paths(root) {
        if !is_absent(&path).await {
            return false;
        }
    }
    true
}

pub(crate) struct RuntimeFiles<const N: usize> {
    paths: [PathBuf; N],
    observed: AtomicBool,
}

impl<const N: usize> RuntimeFiles<N> {
    pub(crate) async fn discover(paths: [PathBuf; N]) -> Option<Self> {
        let files = Self::load(paths).await;
        files.still_absent().await.then_some(files)
    }

    /// Watches the files from startup. A file present then is observed and stays observed.
    pub(crate) async fn load(paths: [PathBuf; N]) -> Self {
        let files = Self {
            paths,
            observed: AtomicBool::new(false),
        };
        files.still_absent().await;
        files
    }

    pub(crate) async fn still_absent(&self) -> bool {
        if self.observed.load(Ordering::Relaxed) {
            return false;
        }
        for path in &self.paths {
            if !is_absent(path).await {
                // The original can keep configuration in memory after a file is removed.
                self.observed.store(true, Ordering::Relaxed);
                return false;
            }
        }
        !self.observed.load(Ordering::Relaxed)
    }
}

pub(crate) fn dotenv_paths(root: &Path) -> [PathBuf; 3] {
    [".env", ".env.local", ".env.development"].map(|name| root.join(name))
}

pub(crate) fn absolute_root(repo_root: &Path) -> Option<PathBuf> {
    if repo_root.is_absolute() {
        return Some(repo_root.to_path_buf());
    }
    env::current_dir().ok().map(|cwd| cwd.join(repo_root))
}

fn app_data_dir(root: &Path) -> Option<PathBuf> {
    let candidate = nonempty_env_path("MASTRA_APP_DATA_DIR")
        .or_else(|| nonempty_env_path("XDG_DATA_HOME").map(|path| path.join("mastracode")))
        .or_else(|| nonempty_env_path("HOME").map(|path| path.join(".local/share/mastracode")))?;
    Some(if candidate.is_absolute() {
        candidate
    } else {
        root.join(candidate)
    })
}

fn nonempty_env_path(name: &str) -> Option<PathBuf> {
    env::var_os(name)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

async fn is_absent(path: &Path) -> bool {
    matches!(tokio::fs::symlink_metadata(path).await, Err(error) if error.kind() == ErrorKind::NotFound)
}
