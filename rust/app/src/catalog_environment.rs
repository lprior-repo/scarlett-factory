//! Detect the local catalog profile without opening credential or dotenv files.

use std::env;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

pub(crate) struct DefaultCatalog {
    configuration_paths: [PathBuf; 4],
    excluded: AtomicBool,
}

impl DefaultCatalog {
    pub(crate) async fn discover(repo_root: &Path) -> Option<Self> {
        if !has_uncredentialed_process_configuration() {
            return None;
        }
        let root = absolute_root(repo_root)?;
        let app_data = app_data_dir(&root)?;
        let catalog = Self {
            configuration_paths: [
                root.join(".env"),
                root.join(".env.local"),
                root.join(".env.development"),
                app_data.join("auth.json"),
            ],
            excluded: AtomicBool::new(false),
        };
        catalog.still_uncredentialed().await.then_some(catalog)
    }

    pub(crate) async fn still_uncredentialed(&self) -> bool {
        if self.excluded.load(Ordering::Relaxed) {
            return false;
        }
        let [dotenv, local, development, auth] = &self.configuration_paths;
        if !is_absent(dotenv).await
            || !is_absent(local).await
            || !is_absent(development).await
            || !is_absent(auth).await
        {
            // The original can keep credentials in memory after their file is removed.
            self.excluded.store(true, Ordering::Relaxed);
            return false;
        }
        !self.excluded.load(Ordering::Relaxed)
    }
}

fn has_uncredentialed_process_configuration() -> bool {
    env::var_os("MASTRA_DEPLOYMENT_ID").is_none()
        && env::var_os("MASTRA_GATEWAY_API_KEY").is_none()
        && env::var_os("MASTRA_GATEWAY_VERSION").as_deref() != Some(std::ffi::OsStr::new("v2"))
        && env::args_os().nth(1).is_none()
}

fn absolute_root(repo_root: &Path) -> Option<PathBuf> {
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
