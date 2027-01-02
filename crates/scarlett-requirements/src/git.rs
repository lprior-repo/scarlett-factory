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

pub fn changed_paths(checkout: &Path, branch: &str) -> Result<Vec<String>> {
    let base = comparison_base(checkout, branch)?;
    let output = run(checkout, &["diff", "--name-only", "--no-renames", &base, "--"])?;
    Ok(output.lines().map(str::to_owned).collect())
}

pub fn deleted_lines(checkout: &Path, branch: &str) -> Result<u64> {
    let base = comparison_base(checkout, branch)?;
    let stats = run(checkout, &["diff", "--numstat", "--no-renames", &base, "--", "*.rs"])?;
    stats.lines().try_fold(0_u64, |sum, line| {
        let mut columns = line.split('\t');
        let _added = columns.next();
        let removed = columns.next().and_then(|value| value.parse::<u64>().ok()).ok_or_else(|| RequirementError::Git { path: checkout.to_path_buf(), reason: "invalid deletion statistics".into() })?;
        sum.checked_add(removed).ok_or_else(|| RequirementError::Git { path: checkout.to_path_buf(), reason: "deletion count overflow".into() })
    })
}

pub fn is_tracked(checkout: &Path, path: &Path) -> Result<bool> {
    let Some(path) = path.to_str() else { return Ok(false) };
    Ok(!run(checkout, &["ls-files", "--", path])?.is_empty())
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
