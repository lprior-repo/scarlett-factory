use std::collections::BTreeSet;
use std::io::Read;
use std::path::Path;

use serde::Deserialize;

use crate::error::{RequirementError, Result, io_error};
use crate::git;

const MAX_BYTES: u64 = 4 * 1024 * 1024;
const MAX_ENTRIES: usize = 10_000;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Register {
    commit: String,
    scope: String,
    tools: Vec<Tool>,
    requirements: Vec<Requirement>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Tool { name: String, version: String }

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Requirement {
    id: String,
    status: Status,
    evidence: Vec<Evidence>,
    discrepancies: Vec<String>,
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Status { NotAssessed, Blocked, Failed, VerifiedWithinScope }

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Evidence { kind: EvidenceKind, reference: String }

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
enum EvidenceKind { Model, Execution, Historical, Disconnected, Superseded, Missing }

fn present(value: &str) -> bool { !value.trim().is_empty() }

pub fn inspect(repo: &Path, path: &Path) -> Result<bool> {
    let file = std::fs::File::open(path).map_err(|error| io_error(path, error))?;
    let mut bytes = Vec::new();
    file.take(MAX_BYTES + 1).read_to_end(&mut bytes).map_err(|error| io_error(path, error))?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err(RequirementError::Command("evidence register exceeds size limit".into()));
    }
    let register: Register = serde_json::from_slice(&bytes)
        .map_err(|error| RequirementError::Command(format!("invalid evidence register: {error}")))?;
    if register.commit != git::head(repo)? || !git::is_clean(repo)? || !present(&register.scope)
        || register.tools.is_empty() || register.tools.len() > MAX_ENTRIES
        || register.requirements.is_empty() || register.requirements.len() > MAX_ENTRIES {
        return Ok(false);
    }
    let mut tools = BTreeSet::new();
    if register.tools.iter().any(|tool| !present(&tool.name) || !present(&tool.version) || !tools.insert(&tool.name)) {
        return Ok(false);
    }
    let mut ids = BTreeSet::new();
    for requirement in &register.requirements {
        if !present(&requirement.id) || !ids.insert(&requirement.id)
            || requirement.evidence.len() > MAX_ENTRIES || requirement.discrepancies.len() > MAX_ENTRIES
            || requirement.evidence.iter().any(|evidence| !present(&evidence.reference))
            || requirement.discrepancies.iter().any(|value| !present(value)) {
            return Ok(false);
        }
        let status = match requirement.status {
            Status::NotAssessed => "not_assessed", Status::Blocked => "blocked",
            Status::Failed => "failed", Status::VerifiedWithinScope => "verified_within_scope",
        };
        let execution = requirement.evidence.iter().any(|evidence| matches!(evidence.kind, EvidenceKind::Execution));
        println!("{}: declared {status}; execution reference: {execution}; open discrepancies: {}", requirement.id, requirement.discrepancies.len());
    }
    println!("Inventory only: declarations have not been independently verified and do not authorize release.");
    Ok(true)
}
