use crate::error::{RequirementError, Result};
use std::path::Path;
use std::process::{Command, Stdio};

const MAX_TARGETS: usize = 64;

pub enum Campaign {
    PullRequest,
    Nightly,
}

impl Campaign {
    fn seconds(&self) -> &'static str {
        match self {
            Self::PullRequest => "-max_total_time=60",
            Self::Nightly => "-max_total_time=3600",
        }
    }
}

pub fn run(repo: &Path, campaign: Campaign) -> Result<bool> {
    let directory = repo.join("verification");
    let output = Command::new("cargo")
        .current_dir(&directory)
        .args(["+nightly", "fuzz", "list"])
        .output()
        .map_err(|error| RequirementError::Command(format!("list fuzz targets: {error}")))?;
    if !output.status.success() || output.stdout.len() > 16 * 1024 {
        return Err(RequirementError::Command("unable to list fuzz targets".into()));
    }
    let names = std::str::from_utf8(&output.stdout)
        .map_err(|error| RequirementError::Command(format!("invalid target list: {error}")))?;
    let targets: Vec<_> = names.lines().filter(|name| !name.is_empty()).collect();
    if targets.is_empty() || targets.len() > MAX_TARGETS || targets.iter().any(|name| {
        !name.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
    }) {
        return Err(RequirementError::Command("invalid fuzz target list".into()));
    }
    let mut children = Vec::new();
    for target in targets {
        let result = Command::new("cargo")
            .current_dir(&directory)
            .args(["+nightly", "fuzz", "run", target, "--", campaign.seconds(), "-timeout=10", "-rss_limit_mb=1024", "-max_len=4096"])
            .stdin(Stdio::null())
            .spawn();
        match result {
            Ok(child) => children.push(child),
            Err(error) => {
                for mut child in children {
                    let _ = child.kill();
                    let _ = child.wait();
                }
                return Err(RequirementError::Command(format!("start fuzz target: {error}")));
            }
        }
    }
    let mut passed = true;
    for mut child in children {
        match child.wait() {
            Ok(status) => passed &= status.success(),
            Err(_) => passed = false,
        }
    }
    Ok(passed)
}
