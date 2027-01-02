use crate::error::{RequirementError, Result};
use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};

const MAX_TARGETS: usize = 64;
const TARGET_LIST_LIMIT: u64 = 16 * 1024;
const CONCURRENT_TARGETS: usize = 4;

pub enum Campaign {
    PullRequest,
    Touched,
    Nightly,
}

impl Campaign {
    fn time_limit(&self) -> &'static str {
        match self {
            Self::PullRequest | Self::Touched => "-max_total_time=60",
            Self::Nightly => "-max_total_time=3600",
        }
    }
}

fn command(repo: &Path, action: &str) -> Command {
    let mut command = Command::new("cargo");
    command
        .current_dir(repo)
        .args(["+nightly", "fuzz", action, "--fuzz-dir", "verification/fuzz"])
        .stdin(Stdio::null());
    command
}

fn target_list_error(cause: impl std::fmt::Display) -> RequirementError {
    RequirementError::Command(format!("list fuzz targets: {cause}"))
}

fn list_targets(repo: &Path) -> Result<String> {
    let mut child = command(repo, "list")
        .stdout(Stdio::piped())
        .spawn()
        .map_err(target_list_error)?;
    let mut bytes = Vec::new();
    let read = match child.stdout.take() {
        Some(stdout) => stdout.take(TARGET_LIST_LIMIT + 1).read_to_end(&mut bytes),
        None => return Err(target_list_error("missing output pipe")),
    };
    let status = child.wait().map_err(target_list_error)?;
    read.map_err(target_list_error)?;
    if bytes.len() as u64 > TARGET_LIST_LIMIT {
        return Err(target_list_error("output exceeded its size limit"));
    }
    if !status.success() {
        return Err(target_list_error(status));
    }
    String::from_utf8(bytes).map_err(target_list_error)
}

fn run_batch(repo: &Path, campaign: &Campaign, targets: &[&str]) -> Result<bool> {
    let staging = tempfile::tempdir().map_err(|error| RequirementError::Command(format!("create fuzz staging directory: {error}")))?;
    let mut children = Vec::with_capacity(targets.len());
    let mut start_error = None;
    for &target in targets {
        let directory = staging.path().join(target);
        std::fs::create_dir(&directory).map_err(|error| RequirementError::Command(format!("create fuzz staging directory: {error}")))?;
        let prefix = format!("-artifact_prefix={}/", directory.display());
        let child = command(repo, "run")
            .args([
                "--sanitizer",
                "address",
                target,
                "--",
                campaign.time_limit(),
                "-timeout=10",
                "-rss_limit_mb=1024",
                "-max_len=4096",
                "-print_final_stats=1",
            ])
            .arg(prefix)
            .spawn();
        match child {
            Ok(child) => children.push((target, child)),
            Err(cause) => {
                start_error = Some(RequirementError::Command(format!(
                    "start fuzz target {target}: {cause}"
                )));
                break;
            }
        }
    }
    let mut passed = true;
    let mut retention_error = None;
    for (target, mut child) in children {
        match child.wait() {
            Ok(status) if status.success() => {}
            Ok(status) => {
                eprintln!("fuzz target {target} failed: {status}");
                passed = false;
                if let Err(error) = retain_failures(repo, target, &staging.path().join(target)) {
                    retention_error = Some(error);
                }
            }
            Err(cause) => {
                eprintln!("wait for fuzz target {target}: {cause}");
                passed = false;
            }
        }
    }
    start_error.or(retention_error).map_or(Ok(passed), Err)
}

fn retain_failures(repo: &Path, target: &str, staging: &Path) -> Result<()> {
    let destination = repo.join("verification/fuzz/artifacts").join(target);
    std::fs::create_dir_all(&destination).map_err(|error| RequirementError::Command(format!("create fuzz artifact directory: {error}")))?;
    let existing = std::fs::read_dir(&destination).map_err(|error| RequirementError::Command(format!("read fuzz artifacts: {error}")))?.take(129).count();
    let entries = std::fs::read_dir(staging).map_err(|error| RequirementError::Command(format!("read fuzz artifacts: {error}")))?;
    for (index, entry) in entries.enumerate() {
        if index >= 64 || existing + index * 2 + 2 > 128 {
            return Err(RequirementError::Command("too many retained fuzz failures".into()));
        }
        let entry = entry.map_err(|error| RequirementError::Command(format!("read fuzz artifact: {error}")))?;
        let metadata = entry.metadata().map_err(|error| RequirementError::Command(format!("read fuzz artifact: {error}")))?;
        if !metadata.is_file() || metadata.len() > 4096 {
            return Err(RequirementError::Command("invalid fuzz artifact".into()));
        }
        let original = destination.join(entry.file_name());
        std::fs::copy(entry.path(), &original).map_err(|error| RequirementError::Command(format!("retain fuzz artifact: {error}")))?;
        minimize_failure(repo, target, &original, staging)?;
    }
    Ok(())
}

fn minimize_failure(repo: &Path, target: &str, original: &Path, staging: &Path) -> Result<()> {
    let minimized = staging.join("minimized");
    let output = format!("-exact_artifact_path={}", minimized.display());
    let status = command(repo, "tmin").args(["--sanitizer", "address", target]).arg(original)
        .args(["--", "-max_total_time=60", "-timeout=10", "-rss_limit_mb=1024"]).arg(output)
        .status().map_err(|error| RequirementError::Command(format!("minimize fuzz failure: {error}")))?;
    if !status.success() {
        return Err(RequirementError::Command("fuzz minimization failed; original retained".into()));
    }
    let metadata = std::fs::metadata(&minimized).map_err(|error| RequirementError::Command(format!("read minimized failure: {error}")))?;
    if !metadata.is_file() || metadata.len() > 4096 {
        return Err(RequirementError::Command("invalid minimized fuzz failure".into()));
    }
    let status = command(repo, "run").args(["--sanitizer", "address", target]).arg(&minimized)
        .status().map_err(|error| RequirementError::Command(format!("replay minimized failure: {error}")))?;
    if status.success() {
        return Err(RequirementError::Command("minimized input did not reproduce failure".into()));
    }
    let name = original.file_name().ok_or_else(|| RequirementError::Command("invalid fuzz artifact name".into()))?.to_string_lossy();
    let destination = original.with_file_name(format!("minimized-{name}"));
    std::fs::copy(&minimized, destination).map_err(|error| RequirementError::Command(format!("retain minimized failure: {error}")))?;
    std::fs::remove_file(minimized).map_err(|error| RequirementError::Command(format!("remove temporary minimized failure: {error}")))?;
    Ok(())
}

fn replay_failures(repo: &Path, targets: &[&str]) -> Result<bool> {
    for target in targets {
        let directory = repo.join("verification/fuzz/artifacts").join(target);
        let entries = match std::fs::read_dir(&directory) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => return Err(RequirementError::Command(format!("read fuzz failures: {error}"))),
        };
        for (index, entry) in entries.enumerate() {
            if index >= 128 {
                return Err(RequirementError::Command("too many retained fuzz failures".into()));
            }
            let entry = entry.map_err(|error| RequirementError::Command(format!("read fuzz failure: {error}")))?;
            let metadata = entry.metadata().map_err(|error| RequirementError::Command(format!("read fuzz failure: {error}")))?;
            if !metadata.is_file() || metadata.len() > 4096 {
                return Err(RequirementError::Command("invalid retained fuzz failure".into()));
            }
            let status = command(repo, "run")
                .args(["--sanitizer", "address", target])
                .arg(entry.path())
                .status()
                .map_err(|error| RequirementError::Command(format!("replay fuzz failure: {error}")))?;
            if !status.success() {
                return Ok(false);
            }
        }
    }
    Ok(true)
}

pub fn run(repo: &Path, campaign: Campaign) -> Result<bool> {
    let names = list_targets(repo)?;
    let targets: Vec<_> = names.lines().take(MAX_TARGETS + 1).collect();
    if targets.is_empty()
        || targets.len() > MAX_TARGETS
        || targets.iter().any(|name| {
            name.is_empty()
                || name.starts_with('-')
                || !name
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
        })
    {
        return Err(target_list_error("invalid target list"));
    }
    if !replay_failures(repo, &targets)? {
        return Ok(false);
    }
    let changed = if matches!(campaign, Campaign::Touched) {
        Some(crate::git::changed_paths(repo, "refs/remotes/origin/main")?)
    } else {
        None
    };
    let selected: Vec<_> = targets.into_iter().filter(|target| {
        changed.as_ref().is_none_or(|paths| {
            paths.iter().any(|path| {
                path == &format!("verification/fuzz/fuzz_targets/{target}.rs")
                    || path == "verification/fuzz/Cargo.toml"
                    || path == "verification/fuzz/Cargo.lock"
                    || path.starts_with("crates/scarlett-core/")
                    || path == "Cargo.toml"
                    || path == "Cargo.lock"
            })
        })
    }).collect();
    let mut passed = true;
    for batch in selected.chunks(CONCURRENT_TARGETS) {
        passed &= run_batch(repo, &campaign, batch)?;
    }
    Ok(passed)
}
