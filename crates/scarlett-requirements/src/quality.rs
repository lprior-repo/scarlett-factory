mod mutation;

use std::io::Read;
use std::path::Path;
use std::process::{Command, ExitStatus};

use crate::error::{RequirementError, Result};

pub use mutation::run as mutation_score;

const COMPARISON_BRANCH: &str = "refs/remotes/origin/main";
const MAX_METADATA_BYTES: u64 = 8 * 1024 * 1024;

#[cfg(test)]
#[path = "quality_tests.rs"]
mod tests;

fn cargo(repo: &Path) -> Command {
    let mut command = Command::new("cargo");
    command.current_dir(repo);
    command
}

fn run(command: &mut Command, label: &str) -> Result<ExitStatus> {
    command.status().map_err(|cause| failed(label, cause))
}

fn failed(label: &str, cause: impl std::fmt::Display) -> RequirementError {
    RequirementError::Command(format!("{label}: {cause}"))
}

pub fn pedantic(repo: &Path) -> Result<bool> {
    run(
        cargo(repo).args([
            "clippy", "--locked", "-p", "scarlett-core", "-p", "scarlett-runtime",
            "-p", "scarlett-server", "--", "-Dwarnings", "-Wclippy::pedantic",
        ]),
        "core and platform lint",
    )
    .map(|status| status.success())
}

pub fn unsafe_evidence(repo: &Path) -> Result<bool> {
    let documented = run(
        cargo(repo).args([
            "clippy", "--locked", "--workspace", "--all-targets", "--",
            "-Fclippy::undocumented_unsafe_blocks",
        ]),
        "unsafe documentation lint",
    )?;
    if !documented.success() {
        return Ok(false);
    }
    run(
        cargo(repo).args(["+nightly", "miri", "test", "--locked", "--workspace"]),
        "Miri workspace tests",
    )
    .map(|status| status.success())
}

pub fn library_panics(repo: &Path) -> Result<bool> {
    run(
        cargo(repo).args([
            "clippy", "--locked", "--workspace", "--lib", "--",
            "-Fclippy::unwrap_used", "-Fclippy::expect_used", "-Fclippy::panic",
        ]),
        "library panic lint",
    )
    .map(|status| status.success())
}

fn metadata_output(command: &mut Command) -> Result<Vec<u8>> {
    let mut child = command
        .stdout(std::process::Stdio::piped())
        .spawn()
        .map_err(|cause| failed("read workspace packages", cause))?;
    let Some(stdout) = child.stdout.take() else {
        return Err(failed("read workspace packages", "missing output"));
    };
    let mut bytes = Vec::new();
    let read = stdout.take(MAX_METADATA_BYTES + 1).read_to_end(&mut bytes);
    if read.is_err() || bytes.len() as u64 > MAX_METADATA_BYTES {
        let _ = child.kill();
        child.wait().map_err(|cause| failed("read workspace packages", cause))?;
        read.map_err(|cause| failed("read workspace packages", cause))?;
        return Err(failed("read workspace packages", "metadata exceeded its size limit"));
    }
    let status = child.wait().map_err(|cause| failed("read workspace packages", cause))?;
    if !status.success() {
        return Err(failed("read workspace packages", "metadata failed"));
    }
    Ok(bytes)
}

fn library_packages(repo: &Path) -> Result<Vec<String>> {
    let bytes = metadata_output(cargo(repo).args(["metadata", "--locked", "--no-deps", "--format-version", "1"]))?;
    let data: serde_json::Value = serde_json::from_slice(&bytes)
        .map_err(|cause| failed("decode workspace packages", cause))?;
    let rows = data["packages"].as_array().ok_or_else(|| failed("decode workspace packages", "missing packages"))?;
    let mut packages = Vec::new();
    for row in rows {
        let is_library = row["targets"].as_array().is_some_and(|targets| targets.iter().any(|target| {
            target["kind"].as_array().is_some_and(|kinds| kinds.iter().any(|kind| {
                matches!(kind.as_str(), Some("lib" | "rlib" | "dylib" | "proc-macro"))
            }))
        }));
        if is_library {
            let name = row["name"].as_str().ok_or_else(|| failed("decode workspace packages", "missing package name"))?;
            packages.push(name.to_owned());
        }
    }
    Ok(packages)
}

pub fn public_api(repo: &Path) -> Result<bool> {
    let packages = library_packages(repo)?;
    if packages.is_empty() {
        return Ok(true);
    }
    let mut command = cargo(repo);
    command.args([
        "semver-checks", "check-release", "--default-features",
        "--baseline-rev", COMPARISON_BRANCH,
    ]);
    for package in packages {
        command.arg("--package").arg(package);
    }
    run(&mut command, "public Rust API compatibility").map(|status| status.success())
}

pub fn compatibility_and_dependencies(repo: &Path) -> Result<bool> {
    if !public_api(repo)? {
        return Ok(false);
    }
    dependencies(repo)
}

pub fn dependencies(repo: &Path) -> Result<bool> {
    let policy = run(
        cargo(repo).args(["deny", "--config", "deny.toml", "--locked", "check", "bans", "licenses", "sources"]),
        "dependency policy",
    );
    let advisories = run(
        cargo(repo).args(["audit", "--file", "Cargo.lock", "--deny", "warnings"]),
        "dependency advisories",
    );
    Ok(policy?.success() && advisories?.success())
}
