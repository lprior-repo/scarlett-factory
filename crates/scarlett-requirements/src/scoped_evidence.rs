use std::collections::BTreeSet;
use std::io::{Read, Write};
use std::path::{Component, Path};
use std::process::{Command, Stdio};

use serde::Deserialize;
use sha2::{Digest, Sha256};

use crate::error::{RequirementError, Result, io_error};
use crate::{git, results};

const MAX_BYTES: u64 = 4 * 1024 * 1024;
const MAX_ENTRIES: usize = 10_000;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Register {
    #[serde(default)]
    version: u32,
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
    #[serde(default)]
    source: Option<Source>,
    status: Status,
    evidence: Vec<Evidence>,
    discrepancies: Option<Vec<String>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Source { path: String, line: usize }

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

fn source_exists(repo: &Path, source: &Source) -> Result<bool> {
    let path = Path::new(&source.path);
    if source.line == 0 || !path.components().all(|part| matches!(part, Component::Normal(_))) {
        return Ok(false);
    }
    let tracked = Command::new("git").arg("-C").arg(repo)
        .args(["ls-files", "--error-unmatch", "--"]).arg(path)
        .env_remove("GIT_DIR").env_remove("GIT_WORK_TREE").env_remove("GIT_INDEX_FILE")
        .stdout(Stdio::null()).stderr(Stdio::null()).status()
        .map_err(|error| RequirementError::Command(format!("source lookup failed: {error}")))?;
    if !tracked.success() { return Ok(false); }
    let file = std::fs::File::open(repo.join(path)).map_err(|error| io_error(path, error))?;
    let mut bytes = Vec::new();
    file.take(MAX_BYTES + 1).read_to_end(&mut bytes).map_err(|error| io_error(path, error))?;
    Ok(bytes.len() as u64 <= MAX_BYTES && !bytes.is_empty()
        && bytes.split(|byte| *byte == b'\n').nth(source.line - 1).is_some())
}

fn run_test(repo: &Path, test: &str) -> Result<bool> {
    let Some((binary, name)) = test.split_once('$') else { return Ok(false); };
    let Some((package, _)) = binary.split_once("::") else { return Ok(false); };
    if package.is_empty() || name.is_empty() || !package.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b':') { return Ok(false); }
    let filter = format!("test(={name})");
    let output = Command::new("cargo").current_dir(repo)
        .args(["nextest", "run", "--message-format", "libtest-json-plus", "-p", package, "-E", &filter])
        .env("NEXTEST_EXPERIMENTAL_LIBTEST_JSON", "1").stdin(Stdio::null()).output()
        .map_err(|error| RequirementError::Command(format!("test run failed: {error}")))?;
    if !output.status.success() || output.stdout.len() as u64 > MAX_BYTES { return Ok(false); }
    let text = String::from_utf8_lossy(&output.stdout);
    let Ok(events) = results::events_from_nextest(&text) else { return Ok(false); };
    Ok(events.iter().any(|(name, outcome)| name == test && *outcome == results::Outcome::Passed)
        && events.iter().all(|(_, outcome)| *outcome != results::Outcome::Failed))
}

fn load(path: &Path) -> Result<(Vec<u8>, Register)> {
    let file = std::fs::File::open(path).map_err(|error| io_error(path, error))?;
    let mut bytes = Vec::new();
    file.take(MAX_BYTES + 1).read_to_end(&mut bytes).map_err(|error| io_error(path, error))?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err(RequirementError::Command("evidence register exceeds size limit".into()));
    }
    let register = serde_json::from_slice(&bytes)
        .map_err(|error| RequirementError::Command(format!("invalid evidence register: {error}")))?;
    Ok((bytes, register))
}

fn validate(repo: &Path, register: &Register) -> Result<bool> {
    if register.version > 1 || register.commit != git::head(repo)? || !git::is_clean(repo)? || !present(&register.scope)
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
            || requirement.evidence.len() > MAX_ENTRIES
            || requirement.discrepancies.as_ref().is_some_and(|values| values.len() > MAX_ENTRIES || values.iter().any(|value| !present(value)))
            || requirement.evidence.iter().any(|evidence| !present(&evidence.reference)) {
            return Ok(false);
        }
        if register.version == 1 {
            let Some(source) = &requirement.source else { return Ok(false); };
            if !source_exists(repo, source)? { return Ok(false); }
            println!("{}: source {}:{}", requirement.id, source.path, source.line);
        }
        let status = match requirement.status {
            Status::NotAssessed => "not_assessed", Status::Blocked => "blocked",
            Status::Failed => "failed", Status::VerifiedWithinScope => "verified_within_scope",
        };
        let execution = requirement.evidence.iter().any(|evidence| matches!(evidence.kind, EvidenceKind::Execution));
        if matches!(requirement.status, Status::VerifiedWithinScope) && !execution {
            eprintln!("{}: verified status requires an execution reference; a model alone is not path coverage", requirement.id);
            return Ok(false);
        }
        for evidence in &requirement.evidence {
            let classification = match evidence.kind {
                EvidenceKind::Model => "model", EvidenceKind::Execution => "execution",
                EvidenceKind::Historical => "historical", EvidenceKind::Disconnected => "disconnected",
                EvidenceKind::Superseded => "superseded", EvidenceKind::Missing => "missing",
            };
            println!("{}: {classification}: {}", requirement.id, evidence.reference);
        }
        if register.version == 1 && matches!(requirement.status, Status::VerifiedWithinScope) {
            if requirement.discrepancies.as_ref().is_none_or(|values| !values.is_empty()) { return Ok(false); }
            for evidence in requirement.evidence.iter().filter(|item| matches!(item.kind, EvidenceKind::Execution)) {
                if !run_test(repo, &evidence.reference)? { return Ok(false); }
            }
            if git::head(repo)? != register.commit || !git::is_clean(repo)? { return Ok(false); }
            println!("{}: verified within scope by current run", requirement.id);
        }
        let discrepancies = match &requirement.discrepancies {
            Some(values) => values.len().to_string(),
            None => "unavailable".to_owned(),
        };
        println!("{}: declared {status}; execution reference: {execution}; open discrepancies: {discrepancies}", requirement.id);
    }
    if register.version == 0 {
        println!("Inventory only: declarations have not been independently verified and do not authorize release.");
    } else {
        println!("Inventory version 1: verified entries reflect only the listed current test runs; this does not authorize release.");
    }
    Ok(true)
}

pub fn inspect(repo: &Path, path: &Path) -> Result<bool> {
    let (_, register) = load(path)?;
    validate(repo, &register)
}

pub fn record(repo: &Path, path: &Path, directory: &Path) -> Result<bool> {
    let (bytes, register) = load(path)?;
    if !validate(repo, &register)? {
        return Ok(false);
    }
    let digest = format!("{:x}", Sha256::digest(&bytes));
    let destination = directory.join(format!("{}-{digest}.json", register.commit));
    let mut file = tempfile::NamedTempFile::new_in(directory).map_err(|error| io_error(directory, error))?;
    file.write_all(&bytes).map_err(|error| io_error(&destination, error))?;
    file.as_file().sync_all().map_err(|error| io_error(&destination, error))?;
    file.persist_noclobber(&destination).map_err(|error| io_error(&destination, error.error))?;
    println!("Recorded {}", destination.display());
    Ok(true)
}
