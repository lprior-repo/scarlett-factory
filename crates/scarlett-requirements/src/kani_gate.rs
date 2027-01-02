use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};

use serde::Deserialize;
use crate::error::{RequirementError, Result, io_error};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Mapping { source: String, function: String, manifest: String, harness: String }

pub fn run(repo: &Path) -> Result<bool> {
    let file = repo.join("verification/kani/critical.json");
    let mut bytes = Vec::new();
    std::fs::File::open(&file).map_err(|error| io_error(&file, error))?.take(65537).read_to_end(&mut bytes).map_err(|error| io_error(&file, error))?;
    if bytes.len() > 65536 { return Err(RequirementError::Command("critical mapping exceeds limit".into())); }
    let mappings: Vec<Mapping> = serde_json::from_slice(&bytes).map_err(|error| RequirementError::Command(format!("invalid critical mapping: {error}")))?;
    if mappings.is_empty() || mappings.len() > 128 { return Err(RequirementError::Command("invalid critical mapping count".into())); }
    for mapping in &mappings {
        if ![&mapping.source, &mapping.manifest].iter().all(|value| { let path = Path::new(value); !path.is_absolute() && path.components().all(|part| matches!(part, std::path::Component::Normal(_))) })
            || ![&mapping.function, &mapping.harness].iter().all(|value| !value.is_empty() && value.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b':')) {
            return Err(RequirementError::Command("invalid critical mapping".into()));
        }
    }
    let marked = crate::critical_inventory::discover(repo)?;
    let mapped: std::collections::BTreeSet<_> = mappings.iter().map(|m| (m.source.clone(), m.function.clone())).collect();
    if mapped.len() != mappings.len() || marked != mapped {
        return Err(RequirementError::Command(format!("critical function mappings do not match markers: missing {:?}, stale {:?}", marked.difference(&mapped).collect::<Vec<_>>(), mapped.difference(&marked).collect::<Vec<_>>())));
    }
    for mapping in mappings {
        let status = Command::new("cargo").current_dir(repo).args(["kani", "--manifest-path", &mapping.manifest, "--harness", &mapping.harness, "--exact", "-j", "1"]).stdin(Stdio::null()).status().map_err(|error| RequirementError::Command(format!("run critical harness: {error}")))?;
        if !status.success() { return Ok(false); }
    }
    Ok(true)
}
