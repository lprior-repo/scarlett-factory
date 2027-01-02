use std::collections::BTreeSet;
use std::io::Read;
use std::path::{Component, Path, PathBuf};

use serde::Deserialize;
use serde_json::Value;

use crate::error::{RequirementError, Result, io_error};
use crate::git;
use crate::results::{Outcome, RunResults};
use crate::tests_index::TestInventory;

const MAX_BYTES: u64 = 4 * 1024 * 1024;
const MAX_ITEMS: usize = 10_000;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Scope {
    name: String,
    contracts: Vec<Contract>,
    discrepancies: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Contract {
    id: String,
    output: PathBuf,
    pointer: String,
    expected: Value,
    checks: Vec<String>,
}

fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> Result<T> {
    let file = std::fs::File::open(path).map_err(|error| io_error(path, error))?;
    let mut bytes = Vec::new();
    file.take(MAX_BYTES + 1).read_to_end(&mut bytes).map_err(|error| io_error(path, error))?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err(RequirementError::Command("scoped release input exceeds size limit".into()));
    }
    serde_json::from_slice(&bytes).map_err(|error| RequirementError::Command(format!("invalid scoped release input: {error}")))
}

fn tracked_path(repo: &Path, relative: &Path) -> Result<Option<PathBuf>> {
    if relative.as_os_str().is_empty() || !relative.components().all(|part| matches!(part, Component::Normal(_))) {
        return Ok(None);
    }
    let root = repo.canonicalize().map_err(|error| io_error(repo, error))?;
    let path = root.join(relative);
    let canonical = path.canonicalize().map_err(|error| io_error(&path, error))?;
    if !canonical.starts_with(&root) || !git::is_tracked(&root, relative)? {
        return Ok(None);
    }
    Ok(Some(canonical))
}

pub fn evaluate(repo: &Path, scope_path: &Path, result_paths: &[PathBuf]) -> Result<bool> {
    let Some(scope_file) = tracked_path(repo, scope_path)? else { return Ok(false) };
    let scope: Scope = read_json(&scope_file)?;
    let head = git::head(repo)?;
    if !git::is_clean(repo)? || scope.name.trim().is_empty() || scope.contracts.is_empty()
        || scope.contracts.len() > MAX_ITEMS || !scope.discrepancies.is_empty() || result_paths.is_empty() {
        return Ok(false);
    }
    let results = RunResults::load(result_paths)?;
    if results.commits().iter().any(|(_, commit)| commit != &head) { return Ok(false); }
    let inventory = TestInventory::scan(repo)?;
    let mut ids = BTreeSet::new();
    for contract in &scope.contracts {
        if contract.id.trim().is_empty() || !ids.insert(&contract.id) || contract.checks.is_empty()
            || contract.checks.len() > MAX_ITEMS || contract.checks.iter().any(|check| !inventory.contains(check) || results.outcome(check) != Some(Outcome::Passed)) {
            return Ok(false);
        }
        let Some(path) = tracked_path(repo, &contract.output)? else { return Ok(false) };
        let output: Value = read_json(&path)?;
        if output.pointer(&contract.pointer) != Some(&contract.expected) { return Ok(false); }
    }
    println!("Scoped acceptance: {} at {}. This does not authorize the whole system or publication.", scope.name, head);
    Ok(true)
}
