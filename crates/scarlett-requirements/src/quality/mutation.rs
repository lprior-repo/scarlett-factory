use std::fs::File;
use std::io::Read as _;
use std::path::Path;
use std::process::{Command, Stdio};

use serde_json::Value;

use crate::error::{Result, io_error};
use crate::git;

use super::{COMPARISON_BRANCH, cargo, failed};

const MINIMUM_CAUGHT_PERCENT: u128 = 90;
const MAX_REPORT_BYTES: u64 = 64 * 1024 * 1024;

pub fn run(repo: &Path) -> Result<bool> {
    let base = git::comparison_base(repo, COMPARISON_BRANCH)?;
    let temp = tempfile::tempdir().map_err(|cause| failed("create mutation evidence directory", cause))?;
    let diff_path = temp.path().join("change.patch");
    let diff = File::create(&diff_path).map_err(|error| io_error(&diff_path, error))?;
    let status = super::run(
        Command::new("git").current_dir(repo).args([
            "diff", "--no-color", "--no-ext-diff", "--no-textconv", "--no-renames", &base, "--", "*.rs",
        ]).stdout(Stdio::from(diff)),
        "read changed Rust lines",
    )?;
    if !status.success() {
        return Ok(false);
    }
    let status = super::run(
        cargo(repo).args([
            "mutants", "--workspace", "--no-config", "--baseline=run", "--test-tool=nextest",
            "--cargo-arg=--locked", "--jobs=1", "--timeout=300", "--build-timeout=600",
            "--in-diff",
        ]).arg(&diff_path).arg("--output").arg(temp.path()),
        "test changed-code mutants",
    )?;
    if !matches!(status.code(), Some(0 | 2)) {
        return Ok(false);
    }
    let evidence = temp.path().join("mutants.out");
    let discovered = read_json(&evidence.join("mutants.json"))?;
    let count = discovered.as_array().ok_or_else(|| failed("mutation evidence", "invalid mutant list"))?.len();
    if count == 0 {
        println!("No mutants found on changed Rust lines");
        return check(&Value::Null, 0);
    }
    check(&read_json(&evidence.join("outcomes.json"))?, count as u64)
}

fn read_json(path: &Path) -> Result<Value> {
    let file = File::open(path).map_err(|error| io_error(path, error))?;
    let mut bytes = Vec::new();
    file.take(MAX_REPORT_BYTES + 1).read_to_end(&mut bytes).map_err(|error| io_error(path, error))?;
    if bytes.len() as u64 > MAX_REPORT_BYTES {
        return Err(failed("mutation evidence", "report exceeds its size limit"));
    }
    serde_json::from_slice(&bytes).map_err(|cause| failed("decode mutation evidence", cause))
}

fn check(report: &Value, discovered: u64) -> Result<bool> {
    if discovered == 0 {
        return Ok(false);
    }
    let count = |field: &str| report[field].as_u64().map(u128::from).ok_or_else(|| failed("mutation evidence", format!("missing or invalid {field}")));
    let (caught, missed, unviable) = (count("caught")?, count("missed")?, count("unviable")?);
    if !report["end_time"].is_string()
        || count("timeout")? != 0
        || count("success")? != 0
        || caught + missed + unviable != u128::from(discovered)
        || count("total_mutants")? != u128::from(discovered)
    {
        return Err(failed("mutation evidence", "not all mutants have a conclusive result"));
    }
    let viable = caught + missed;
    println!("Changed-code mutation score: {caught}/{viable} caught; {unviable} unviable (minimum {MINIMUM_CAUGHT_PERCENT}%)");
    Ok(viable > 0 && missed == 0 && caught * 100 >= viable * MINIMUM_CAUGHT_PERCENT)
}

#[cfg(test)]
mod tests;
