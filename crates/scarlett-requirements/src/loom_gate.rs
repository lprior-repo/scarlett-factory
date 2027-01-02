use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};

use crate::error::{RequirementError, Result};

fn failure(cause: impl std::fmt::Display) -> RequirementError {
    RequirementError::Command(format!("Loom gate: {cause}"))
}

pub fn run(repo: &Path) -> Result<bool> {
    let mut child = Command::new("cargo").current_dir(repo)
        .args(["metadata", "--locked", "--no-deps", "--format-version", "1"])
        .stdout(Stdio::piped()).spawn().map_err(failure)?;
    let mut data = Vec::new();
    let output = child.stdout.take().ok_or_else(|| failure("missing metadata output"))?;
    output.take(8 * 1024 * 1024 + 1).read_to_end(&mut data).map_err(failure)?;
    let status = child.wait().map_err(failure)?;
    if !status.success() || data.len() > 8 * 1024 * 1024 {
        return Err(failure("invalid or oversized workspace metadata"));
    }
    let metadata: serde_json::Value = serde_json::from_slice(&data).map_err(failure)?;
    let packages = metadata["packages"].as_array().ok_or_else(|| failure("missing packages"))?;
    if packages.len() > 1024 { return Err(failure("too many packages")); }
    for package in packages {
        let dependencies = package["dependencies"].as_array().ok_or_else(|| failure("missing dependencies"))?;
        if !dependencies.iter().any(|dependency| dependency["name"] == "loom") { continue; }
        let name = package["name"].as_str().ok_or_else(|| failure("missing package name"))?;
        let targets = package["targets"].as_array().ok_or_else(|| failure("missing targets"))?;
        let tests: Vec<_> = targets.iter().filter_map(|target| {
            let name = target["name"].as_str()?;
            let kinds = target["kind"].as_array()?;
            (name.contains("loom") && kinds.iter().any(|kind| kind == "test")).then_some(name)
        }).collect();
        if tests.is_empty() || tests.len() > 64 { return Err(failure(format!("{name} needs bounded Loom integration tests"))); }
        for test in tests {
            let status = Command::new("cargo").current_dir(repo)
                .args(["test", "--locked", "--release", "-p", name, "--test", test])
                .env("RUSTFLAGS", "--cfg loom")
                .env("LOOM_MAX_PREEMPTIONS", "2")
                .env("LOOM_MAX_BRANCHES", "10000")
                .env("LOOM_MAX_PERMUTATIONS", "10000")
                .status().map_err(failure)?;
            if !status.success() { return Ok(false); }
        }
    }
    Ok(true)
}
