use std::cell::Cell;
use std::env;
use std::fs;
use std::io;
use std::path::PathBuf;

use anyhow::{Result, anyhow};

use crate::worker::log;

const PAUSE_ENV: &str = "SCARLETT_MERGE_PAUSE_FILE";

/// The operator's stop switch. While the file exists the worker merges
/// nothing, pushes nothing and writes no verdict.
#[derive(Default)]
pub struct PauseSwitch {
    file: Option<PathBuf>,
    engaged: Cell<bool>,
}

impl PauseSwitch {
    pub fn from_env() -> Result<Self> {
        let file = env::var_os(PAUSE_ENV).map(PathBuf::from);
        if file.as_ref().is_some_and(|path| !path.is_absolute()) {
            return Err(anyhow!("{PAUSE_ENV} must be an absolute path"));
        }
        Ok(Self { file, engaged: Cell::new(false) })
    }

    /// Reads the switch now. Only a definite "not found" counts as running: a
    /// path that cannot be read might be a pause the operator asked for.
    pub fn engaged(&self) -> bool {
        let Some(file) = &self.file else {
            return false;
        };
        let reason = match fs::symlink_metadata(file) {
            Ok(_) => Some(format!("{} exists", file.display())),
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(error) => Some(format!("{} cannot be read: {error}", file.display())),
        };
        let engaged = reason.is_some();
        if self.engaged.replace(engaged) != engaged {
            match reason {
                Some(reason) => log(format_args!("merging is paused: {reason}")),
                None => log(format_args!("merging resumed: {} is gone", file.display())),
            }
        }
        engaged
    }
}
