use std::borrow::Cow;
use std::collections::HashMap;
use std::ffi::OsStr;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use super::skill_overrides_read::{Origin, Original};

const BUNDLED: [(&str, &str); 13] = [
    (
        "skill-writer",
        "---\nname: skill-writer\ndescription: Improve skills using measured failures and reflective evaluation\n---\nPrioritize the skills with the most failed runs in the supplied project evidence. Preserve each skill's baseline and evaluate realistic tasks with explicit expectations. Use GEPA-style reflective optimization: capture trajectories and actionable failure feedback, propose bounded candidate revisions, evaluate against the same baseline tasks and separate held-out tasks, and retain improvements only when supported by evidence. Record candidates, per-task scores, safety findings and unavailable measurements; never claim an evaluation ran when it did not.\n",
    ),
    (
        "architectural-drift",
        "---\nname: architectural-drift\ndescription: Review changes for architectural drift\n---\nTrace changed behavior through its real callers and persistence boundaries. Compare domain ownership, dependency direction, public contracts, failure handling, resource limits and security boundaries with the existing architecture. Report concrete reachable regressions and evidence-backed drift, including missing integration coverage.\n",
    ),
    (
        "test-reviewer",
        "---\nname: test-reviewer\ndescription: Review evidence and design effective verification gates\n---\nExamine each requirement and its observable outcomes. Design independent acceptance, boundary, failure and property checks that exercise real entry points. Identify missing coverage, weakened assertions, nondeterminism and tests that merely repeat implementation details. Specify gate commands and evidence needed to detect regressions, and report unresolved gaps explicitly.\n",
    ),
    (
        "rust-contract",
        "---\nname: rust-contract\ndescription: Specify and verify Rust behavior contracts\n---\nFor each requirement, identify the observable behavior, preconditions, postconditions, invariants, failure cases, and resource limits. Model domain states and invalid transitions in Rust types. Write acceptance tests exercising the public entry point, including boundary and failure cases, and property tests for applicable invariants. Identify proof obligations and suitable verification methods. Record traceability from each requirement to its tests and production functions. Avoid prescribing architecture unless required by the behavior.\n",
    ),
    (
        "configure-factory-rules",
        include_str!(
            "../../../assets/factory-skill-originals-assets/configure-factory-rules/SKILL.md"
        ),
    ),
    (
        "factory-build",
        include_str!("../../../assets/factory-skill-originals-assets/factory-build/SKILL.md"),
    ),
    (
        "factory-gitlab-rereview",
        include_str!(
            "../../../assets/factory-skill-originals-assets/factory-gitlab-rereview/SKILL.md"
        ),
    ),
    (
        "factory-gitlab-review",
        include_str!("../../../assets/factory-skill-originals-assets/factory-gitlab-review/SKILL.md"),
    ),
    (
        "factory-plan",
        include_str!("../../../assets/factory-skill-originals-assets/factory-plan/SKILL.md"),
    ),
    (
        "factory-rereview",
        include_str!("../../../assets/factory-skill-originals-assets/factory-rereview/SKILL.md"),
    ),
    (
        "factory-review",
        include_str!("../../../assets/factory-skill-originals-assets/factory-review/SKILL.md"),
    ),
    (
        "factory-self-review",
        include_str!("../../../assets/factory-skill-originals-assets/factory-self-review/SKILL.md"),
    ),
    (
        "factory-triage",
        include_str!("../../../assets/factory-skill-originals-assets/factory-triage/SKILL.md"),
    ),
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct OriginalRecord {
    name: String,
    raw: Cow<'static, str>,
    origin: Origin,
}

impl OriginalRecord {
    pub(super) fn as_original(&self) -> Original<'_> {
        Original {
            name: &self.name,
            raw: self.raw.as_ref(),
            origin: self.origin,
        }
    }
}

pub(super) fn resolve_local_root(cwd: &Path) -> Option<PathBuf> {
    let public_parent = if cwd.file_name() == Some(OsStr::new("public")) {
        cwd.parent().map(|parent| parent.join("factory-skills"))
    } else {
        None
    };
    [
        Some(cwd.join("src/scarlett/factory-skills")),
        Some(cwd.join("src/scarlett/public/factory-skills")),
        public_parent,
        Some(cwd.join("public/factory-skills")),
        Some(cwd.join("factory-skills")),
        Some(cwd.join("output/factory-skills")),
    ]
    .into_iter()
    .flatten()
    .find(|candidate| candidate.exists())
}

pub(super) fn discover_originals(
    local_root: Option<&Path>,
    code: &[(&str, &str)],
) -> io::Result<Vec<OriginalRecord>> {
    let mut is_directory: HashMap<String, bool> = BUNDLED
        .iter()
        .map(|(name, _)| ((*name).to_owned(), true))
        .collect();
    if let Some(root) = local_root {
        for entry in fs::read_dir(root)? {
            let entry = entry?;
            is_directory.insert(
                entry.file_name().to_string_lossy().into_owned(),
                entry_is_directory(&entry),
            );
        }
    }
    for (name, _) in code {
        is_directory.insert((*name).to_owned(), true);
    }

    let mut names: Vec<String> = is_directory
        .into_iter()
        .filter_map(|(name, directory)| directory.then_some(name))
        .collect();
    names.sort_by(|left, right| left.encode_utf16().cmp(right.encode_utf16()));

    Ok(names
        .into_iter()
        .filter_map(|name| read_original(local_root, code, name))
        .collect())
}

pub(super) fn discover_named_original(
    local_root: Option<&Path>,
    name: String,
) -> io::Result<Option<OriginalRecord>> {
    if let Some(root) = local_root {
        for entry in fs::read_dir(root)? {
            let entry = entry?;
            if entry.file_name() == name.as_str() {
                if !entry_is_directory(&entry) {
                    return Ok(None);
                }
                break;
            }
        }
    }
    Ok(read_original(local_root, &[], name))
}

fn read_original(
    local_root: Option<&Path>,
    code: &[(&str, &str)],
    name: String,
) -> Option<OriginalRecord> {
    if let Some((_, raw)) = code.iter().find(|(code_name, _)| *code_name == name) {
        return Some(OriginalRecord {
            name,
            raw: Cow::Owned((*raw).to_owned()),
            origin: Origin::Code,
        });
    }
    if let Some(root) = local_root {
        let file = root.join(&name).join("SKILL.md");
        if fs::metadata(&file).is_ok() {
            let bytes = fs::read(&file).ok()?;
            let raw = String::from_utf8(bytes)
                .unwrap_or_else(|error| String::from_utf8_lossy(error.as_bytes()).into_owned());
            return Some(OriginalRecord {
                name,
                raw: Cow::Owned(raw),
                origin: Origin::Folder,
            });
        }
    }
    let (_, raw) = BUNDLED
        .iter()
        .find(|(bundled_name, _)| *bundled_name == name)?;
    Some(OriginalRecord {
        name,
        raw: Cow::Borrowed(raw),
        origin: Origin::Bundled,
    })
}

fn entry_is_directory(entry: &fs::DirEntry) -> bool {
    match entry.file_type() {
        Ok(file_type) if file_type.is_symlink() => {
            fs::metadata(entry.path()).is_ok_and(|metadata| metadata.is_dir())
        }
        Ok(file_type) => file_type.is_dir(),
        Err(_) => false,
    }
}
