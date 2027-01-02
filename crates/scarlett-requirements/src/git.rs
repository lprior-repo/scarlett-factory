use crate::error::{RequirementError, Result};
use std::path::Path;
use std::process::Command;

fn run(checkout: &Path, args: &[&str]) -> Result<String> {
    let fail = |reason: String| RequirementError::Git {
        path: checkout.to_path_buf(),
        reason,
    };
    let output = Command::new("git")
        .arg("-C")
        .arg(checkout)
        .args(args)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .output()
        .map_err(|error| fail(error.to_string()))?;
    if !output.status.success() {
        return Err(fail(
            String::from_utf8_lossy(&output.stderr).trim().to_string(),
        ));
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

pub fn comparison_base(checkout: &Path, branch: &str) -> Result<String> {
    run(checkout, &["merge-base", branch, "HEAD"])
}

pub fn head(checkout: &Path) -> Result<String> {
    run(checkout, &["rev-parse", "HEAD"])
}

pub fn is_clean(checkout: &Path) -> Result<bool> {
    run(
        checkout,
        &["status", "--porcelain", "--untracked-files=normal"],
    )
    .map(|text| text.is_empty())
}
