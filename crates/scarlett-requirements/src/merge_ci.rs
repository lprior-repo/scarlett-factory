use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};

use crate::error::{RequirementError, Result, io_error};
use crate::git;

fn clean_head(repo: &Path) -> Result<String> {
    if !git::is_clean(repo)? {
        return Err(RequirementError::Command("integration checkout is dirty".into()));
    }
    git::head(repo)
}

pub fn record(repo: &Path, output: &Path) -> Result<bool> {
    let before = clean_head(repo)?;
    let status = Command::new("moon").arg("ci").current_dir(repo).stdin(Stdio::null()).status()
        .map_err(|error| RequirementError::Command(format!("run integration CI: {error}")))?;
    if !status.success() { return Ok(false); }
    if clean_head(repo)? != before {
        return Err(RequirementError::Command("integration commit changed during CI".into()));
    }
    let mut file = std::fs::OpenOptions::new().write(true).create_new(true).open(output).map_err(|error| io_error(output, error))?;
    std::io::Write::write_all(&mut file, before.as_bytes()).map_err(|error| io_error(output, error))?;
    Ok(true)
}

pub fn verify(repo: &Path, input: &Path) -> Result<bool> {
    let mut value = String::new();
    std::fs::File::open(input).map_err(|error| io_error(input, error))?.take(129).read_to_string(&mut value).map_err(|error| io_error(input, error))?;
    Ok(value.len() <= 128 && value == clean_head(repo)?)
}
