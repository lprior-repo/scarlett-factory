//! Operator pause switch for automated factory work.
//!
//! While the configured file exists, no lane begins a new run or a new model
//! call. Running work, lease renewal, and the settlement or recovery of runs
//! that already executed continue. Every claim point asks the same switch
//! through [`DispatchPause::refresh`].

use std::io::ErrorKind;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};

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

/// What the last check of the pause file found.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum Hold {
    #[default]
    Open,
    /// The pause file exists.
    File,
    /// The pause file could not be checked, so claims are held.
    Unchecked(ErrorKind),
}

/// Pause state shared by every clone of one switch.
#[derive(Debug, Clone, Default)]
pub struct DispatchPause {
    path: Option<PathBuf>,
    hold: Arc<Mutex<Hold>>,
}

impl DispatchPause {
    /// A switch with no pause file; claims are never held.
    pub fn disabled() -> Self {
        Self::default()
    }

    /// A switch that pauses while `path` exists.
    pub fn at(path: PathBuf) -> Self {
        Self {
            path: Some(path),
            hold: Arc::default(),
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
        *self.hold.lock().unwrap_or_else(PoisonError::into_inner) != Hold::Open
    }

    /// Records `hold` and returns whether it differs from the last check.
    fn record(&self, hold: Hold) -> bool {
        let mut current = self.hold.lock().unwrap_or_else(PoisonError::into_inner);
        std::mem::replace(&mut *current, hold) != hold
    }

    /// Re-reads the pause file, records the result and returns whether
    /// new work is held. Any failure other than "not found" holds it,
    /// because a file that cannot be checked may still be the operator's pause.
    /// A change of state, or of the reason for holding, is logged once.
    pub async fn refresh(&self) -> bool {
        let Some(path) = &self.path else {
            return false;
        };
        let (hold, detail) = match tokio::fs::symlink_metadata(path).await {
            Ok(_) => (Hold::File, None),
            Err(error) if error.kind() == ErrorKind::NotFound => (Hold::Open, None),
            Err(error) => (Hold::Unchecked(error.kind()), Some(error)),
        };
        if self.record(hold) {
            let path = path.display();
            match (hold, detail) {
                (Hold::Open, _) => {
                    tracing::info!(%path, "pause file removed; dispatch claims resumed");
                }
                (_, None) => {
                    tracing::warn!(%path, "dispatch claims paused by the pause file");
                }
                (_, Some(error)) => tracing::warn!(
                    %path,
                    %error,
                    "dispatch pause file could not be checked; dispatch claims paused"
                ),
            }
        }
        hold != Hold::Open
    }
}

#[cfg(test)]
mod tests {
    use super::{DispatchPause, ErrorKind, Hold, PauseConfigError};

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
        assert!(
            pause.refresh().await,
            "an unchecked pause file must fail closed"
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_change_of_reason_is_a_change_of_state() -> Result<(), std::io::Error> {
        let dir = tempfile::tempdir()?;
        let parent = dir.path().join("parent");
        std::fs::create_dir(&parent)?;
        std::fs::write(parent.join("pause"), b"")?;
        let pause = DispatchPause::at(parent.join("pause"));
        assert!(pause.refresh().await);
        assert!(
            !pause.record(Hold::File),
            "an unchanged reason is not logged again"
        );
        // The file goes and its path becomes unreadable: still held, for a new reason.
        std::fs::remove_dir_all(&parent)?;
        std::fs::write(&parent, b"")?;
        assert!(pause.refresh().await);
        assert!(!pause.record(Hold::Unchecked(ErrorKind::NotADirectory)));
        assert!(pause.record(Hold::File), "a new reason must be logged");
        Ok(())
    }

    #[tokio::test]
    async fn disabled_switch_never_holds_claims() {
        assert!(!DispatchPause::disabled().refresh().await);
    }
}
