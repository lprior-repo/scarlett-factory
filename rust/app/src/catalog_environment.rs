//! Detect when the original may have loaded local configuration files.

use std::env;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

/// The original reads local configuration once at boot and keeps it in memory, so files that
/// appear later do not change what it serves.
pub(crate) async fn uncredentialed_at_boot(repo_root: &Path) -> bool {
    if !has_uncredentialed_process_configuration() {
        return false;
    }
    let Some(root) = absolute_root(repo_root) else {
        return false;
    };
    let Some(data) = app_data_dir(&root) else {
        return false;
    };
    let [dotenv, local, development] = dotenv_paths(&root);
    for path in [dotenv, local, development, data.join("auth.json")] {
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
        let files = Self {
            paths,
            observed: AtomicBool::new(false),
        };
        files.still_absent().await.then_some(files)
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

fn has_uncredentialed_process_configuration() -> bool {
    env::var_os("MASTRA_DEPLOYMENT_ID").is_none()
        && env::var_os("MASTRA_GATEWAY_API_KEY").is_none()
        && env::var_os("MASTRA_GATEWAY_VERSION").as_deref() != Some(std::ffi::OsStr::new("v2"))
        && env::args_os().nth(1).is_none()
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
