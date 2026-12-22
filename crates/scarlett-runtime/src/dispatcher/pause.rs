//! Operator pause switch for dispatch claims.
//!
//! While the configured file exists the dispatcher starts no new claims.
//! Running work, lease renewal, settlement and recovery are not gated here.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};

/// Environment variable naming the pause file. Its value must be absolute.
pub const PAUSE_FILE_ENV: &str = "SCARLETT_DISPATCH_PAUSE_FILE";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PauseConfigError {
    NotAbsolute(String),
}

impl std::fmt::Display for PauseConfigError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotAbsolute(value) => write!(
                f,
                "{PAUSE_FILE_ENV} must be an absolute path; {value:?} is not"
            ),
        }
    }
}

impl std::error::Error for PauseConfigError {}

/// Pause state shared by every clone of one switch.
#[derive(Debug, Clone)]
pub struct DispatchPause {
    path: Option<PathBuf>,
    paused: Arc<AtomicBool>,
}

static PROCESS_PAUSE: OnceLock<DispatchPause> = OnceLock::new();

impl DispatchPause {
    /// A switch with no pause file; claims are never held.
    pub fn disabled() -> Self {
        Self {
            path: None,
            paused: Arc::new(AtomicBool::new(false)),
        }
    }

    /// A switch that pauses while `path` exists.
    pub fn at(path: PathBuf) -> Self {
        Self {
            path: Some(path),
            paused: Arc::new(AtomicBool::new(false)),
        }
    }

    /// Parses the configured value. An unset value disables the switch; a
    /// relative or empty value is an error rather than a silent disable.
    pub fn from_config(value: Option<&str>) -> Result<Self, PauseConfigError> {
        let Some(raw) = value else {
            return Ok(Self::disabled());
        };
        let path = PathBuf::from(raw);
        if !path.is_absolute() {
            return Err(PauseConfigError::NotAbsolute(raw.to_owned()));
        }
        Ok(Self::at(path))
    }

    /// The pause state as of the last refresh.
    pub fn is_paused(&self) -> bool {
        self.paused.load(Ordering::Acquire)
    }

    /// Re-reads the pause file, records the result and returns whether
    /// claims are held. Any failure other than "not found" holds claims,
    /// because a file that cannot be checked may still be the operator's pause.
    pub async fn refresh(&self) -> bool {
        let Some(path) = &self.path else {
            return false;
        };
        let (paused, detail) = match tokio::fs::symlink_metadata(path).await {
            Ok(_) => (true, None),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => (false, None),
            Err(error) => (true, Some(error.to_string())),
        };
        let previous = self.paused.swap(paused, Ordering::AcqRel);
        if previous != paused {
            match (paused, detail) {
                (true, None) => tracing::warn!(
                    path = %path.display(),
                    "dispatch claims paused by the pause file"
                ),
                (true, Some(detail)) => tracing::warn!(
                    path = %path.display(),
                    error = %detail,
                    "dispatch pause file could not be checked; dispatch claims paused"
                ),
                (false, _) => tracing::info!(
                    path = %path.display(),
                    "pause file removed; dispatch claims resumed"
                ),
            }
        }
        paused
    }
}

/// Installs the process-wide switch. Dispatchers built afterwards inherit it.
pub fn install_process_pause(pause: DispatchPause) -> Result<(), &'static str> {
    PROCESS_PAUSE
        .set(pause)
        .map_err(|_| "the dispatch pause switch is already installed")
}

/// The process-wide switch, or a disabled one when none was installed.
pub fn process_pause() -> DispatchPause {
    PROCESS_PAUSE
        .get()
        .cloned()
        .unwrap_or_else(DispatchPause::disabled)
}

#[cfg(test)]
mod tests {
    use super::{DispatchPause, PauseConfigError};

    #[test]
    fn unset_value_disables_the_switch() -> Result<(), PauseConfigError> {
        let pause = DispatchPause::from_config(None)?;
        assert!(pause.path.is_none());
        Ok(())
    }

    #[test]
    fn relative_and_empty_values_are_startup_errors() {
        for value in ["relative/pause", "pause", ""] {
            assert_eq!(
                DispatchPause::from_config(Some(value)).err(),
                Some(PauseConfigError::NotAbsolute(value.to_owned())),
                "{value:?} must be rejected"
            );
        }
    }

    #[tokio::test]
    async fn presence_of_the_file_pauses_and_its_removal_resumes() -> Result<(), std::io::Error> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("pause");
        let pause = DispatchPause::at(path.clone());
        assert!(!pause.refresh().await, "a missing file does not pause");
        std::fs::write(&path, b"")?;
        assert!(pause.refresh().await);
        assert!(pause.is_paused());
        std::fs::remove_file(&path)?;
        assert!(!pause.refresh().await);
        assert!(!pause.is_paused());
        Ok(())
    }

    #[tokio::test]
    async fn an_unreadable_path_holds_claims() -> Result<(), std::io::Error> {
        let dir = tempfile::tempdir()?;
        let blocker = dir.path().join("regular-file");
        std::fs::write(&blocker, b"")?;
        // A path beneath a regular file fails with a reason other than "not found".
        let pause = DispatchPause::at(blocker.join("pause"));
        assert!(pause.refresh().await, "an unchecked pause file must fail closed");
        Ok(())
    }

    #[tokio::test]
    async fn disabled_switch_never_holds_claims() {
        assert!(!DispatchPause::disabled().refresh().await);
    }
}
