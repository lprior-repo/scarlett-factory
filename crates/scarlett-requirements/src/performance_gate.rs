use std::fs::File;
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::process::Command;

use serde::Deserialize;

use crate::error::{RequirementError, Result, io_error};

const MAX_BYTES: u64 = 1024 * 1024;
const MAX_CLAUSES: usize = 128;
const MAX_SAMPLES: usize = 1_000_000;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Clause {
    clause: String,
    package: String,
    bench: String,
    filter: String,
    baseline: String,
    sample_dir: PathBuf,
    p50_ns: f64,
    p99_ns: f64,
}

#[derive(Deserialize)]
struct Samples {
    iters: Vec<f64>,
    times: Vec<f64>,
}

fn failure(message: impl std::fmt::Display) -> RequirementError {
    RequirementError::Command(format!("performance gate: {message}"))
}

fn read<T: serde::de::DeserializeOwned>(path: &Path) -> Result<T> {
    let file = File::open(path).map_err(|e| io_error(path, e))?;
    let mut bytes = Vec::new();
    file.take(MAX_BYTES + 1).read_to_end(&mut bytes).map_err(|e| io_error(path, e))?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err(failure("input exceeds size limit"));
    }
    serde_json::from_slice(&bytes).map_err(failure)
}

fn valid_name(value: &str) -> bool {
    !value.is_empty() && value.len() <= 128 && value.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.')) && value != "." && value != ".."
}

fn validate(clause: &Clause) -> Result<()> {
    if !valid_name(&clause.package) || !valid_name(&clause.bench) || !valid_name(&clause.baseline)
        || clause.baseline == "new" || clause.clause.is_empty() || clause.clause.len() > 256
        || clause.filter.is_empty() || clause.filter.len() > 256
        || clause.sample_dir.as_os_str().is_empty()
        || !clause.sample_dir.components().all(|c| matches!(c, Component::Normal(_)))
        || !clause.p50_ns.is_finite() || clause.p50_ns <= 0.0
        || !clause.p99_ns.is_finite() || clause.p99_ns <= 0.0 {
        return Err(failure("invalid clause benchmark configuration"));
    }
    Ok(())
}

fn percentiles(path: &Path) -> Result<(f64, f64)> {
    let samples: Samples = read(path)?;
    if samples.iters.is_empty() || samples.iters.len() > MAX_SAMPLES || samples.iters.len() != samples.times.len() {
        return Err(failure("invalid sample count"));
    }
    let mut values = Vec::with_capacity(samples.iters.len());
    for (iterations, time) in samples.iters.into_iter().zip(samples.times) {
        let value = time / iterations;
        if !iterations.is_finite() || iterations <= 0.0 || !value.is_finite() || value <= 0.0 {
            return Err(failure("invalid sample measurement"));
        }
        values.push(value);
    }
    values.sort_by(f64::total_cmp);
    let count = values.len();
    Ok((values[(count - 1) / 2], values[(count * 99).div_ceil(100) - 1]))
}

fn run_clause(repo: &Path, clause: &Clause) -> Result<bool> {
    validate(clause)?;
    let root = repo.join("target/criterion").join(&clause.sample_dir);
    let baseline = percentiles(&root.join(&clause.baseline).join("sample.json"))?;
    let candidate = root.join("new/sample.json");
    match std::fs::remove_file(&candidate) {
        Ok(()) => (),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => (),
        Err(error) => return Err(io_error(&candidate, error)),
    }
    let status = Command::new("cargo").current_dir(repo).env("CARGO_TARGET_DIR", repo.join("target"))
        .args(["bench", "--locked", "--package", &clause.package, "--bench", &clause.bench, "--", &clause.filter, "--baseline", &clause.baseline, "--noplot"])
        .status().map_err(failure)?;
    if !status.success() { return Ok(false); }
    let current = percentiles(&candidate)?;
    let passed = current.0 <= clause.p50_ns && current.1 <= clause.p99_ns
        && current.0 <= baseline.0 * 1.02 && current.1 <= baseline.1 * 1.02;
    println!("{}: p50 {:.2} ns, p99 {:.2} ns; baseline {:.2}/{:.2} ns; {}", clause.clause, current.0, current.1, baseline.0, baseline.1, if passed { "pass" } else { "fail" });
    Ok(passed)
}

pub fn run(repo: &Path, path: &Path) -> Result<bool> {
    let clauses: Vec<Clause> = read(path)?;
    if clauses.is_empty() || clauses.len() > MAX_CLAUSES { return Err(failure("invalid clause count")); }
    let mut passed = true;
    for clause in &clauses { passed &= run_clause(repo, clause)?; }
    Ok(passed)
}
