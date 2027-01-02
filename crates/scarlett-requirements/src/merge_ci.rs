use std::path::Path;
use std::process::{Command, Stdio};

use crate::error::{RequirementError, Result};
use crate::git;

fn clean_head(repo: &Path) -> Result<String> {
    if !git::is_clean(repo)? {
        return Err(RequirementError::Command("integration checkout is dirty".into()));
    }
    git::head(repo)
}

pub fn run(repo: &Path) -> Result<bool> {
    let before = clean_head(repo)?;
    let mut command = Command::new("moon");
    command.args(["ci", "--force"]).current_dir(repo).stdin(Stdio::null());
    for (key, _) in std::env::vars_os() {
        if key.to_string_lossy().starts_with("MOON_") {
            command.env_remove(key);
        }
    }
    let status = command.status()
        .map_err(|error| RequirementError::Command(format!("run integration CI: {error}")))?;
    if !status.success() { return Ok(false); }
    if clean_head(repo)? != before {
        return Err(RequirementError::Command("integration commit changed during CI".into()));
    }
    Ok(true)
}
