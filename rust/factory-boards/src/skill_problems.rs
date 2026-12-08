//! `findBoardSkillProblems` of `dist/skills/app-skills.js`: problems with the skills a board's
//! phases name in `runner.skill`. A skill is found when it is a code skill, bundled with Factory,
//! one of the project's own, or present as `<skill>/SKILL.md` under the app's local
//! `factory-skills` folder.
//!
//! The original resolves that folder with `resolveLocalFactorySkillsPath()` of
//! `dist/workspace.js`, which reads `process.cwd()`; this port takes the base directory and the
//! bundled folder as parameters instead, so the caller decides where discovery looks.
//! [`resolve_local_factory_skills_path`] reproduces the resolver: the first existing candidate of
//! the fixed ordered list wins, and a candidate equal to the bundled folder is skipped.
//! [`find_board_skill_problems`] checks the resolved root when one is configured.

use std::collections::HashSet;
use std::ffi::OsStr;
use std::path::{Component, Path, PathBuf};

use crate::board::Board;
use crate::phase::PhaseKind;

/// `FACTORY_SKILL_NAMES` of `dist/workspace.js`.
const FACTORY_SKILL_NAMES: [&str; 9] = [
    "configure-factory-rules",
    "factory-build",
    "factory-gitlab-rereview",
    "factory-gitlab-review",
    "factory-plan",
    "factory-rereview",
    "factory-review",
    "factory-self-review",
    "factory-triage",
];

/// `REVIEW_ONLY_FACTORY_SKILLS` of `dist/workspace.js`.
const REVIEW_ONLY_FACTORY_SKILLS: [&str; 5] = [
    "factory-gitlab-rereview",
    "factory-gitlab-review",
    "factory-rereview",
    "factory-review",
    "factory-self-review",
];

/// The local `factory-skills` folders `resolveLocalFactorySkillsPath` of `dist/workspace.js`
/// probes, in its order. A `public` base also probes the folder beside it.
fn candidate_paths(base: &Path) -> Vec<PathBuf> {
    let mut candidates = vec![
        base.join("src").join("mastra").join("factory-skills"),
        base.join("src")
            .join("mastra")
            .join("public")
            .join("factory-skills"),
    ];
    if base.file_name() == Some(OsStr::new("public"))
        && let Some(parent) = base.parent()
    {
        candidates.push(parent.join("factory-skills"));
    }
    candidates.push(base.join("public").join("factory-skills"));
    candidates.push(base.join("factory-skills"));
    candidates.push(base.join("output").join("factory-skills"));
    candidates
}

/// The first candidate that exists and is not the bundled folder, or `None` when no candidate
/// exists. `path.normalize` parity: the bundled check compares normalized lexical paths, and a
/// candidate equal to the bundled folder is skipped rather than resolved.
pub fn resolve_local_factory_skills_path(base: &Path, bundled: Option<&Path>) -> Option<PathBuf> {
    candidate_paths(base)
        .into_iter()
        .find(|candidate| candidate.exists() && !is_bundled(candidate, bundled))
}

fn is_bundled(candidate: &Path, bundled: Option<&Path>) -> bool {
    bundled.is_some_and(|bundled| normalize_lexical(candidate) == normalize_lexical(bundled))
}

/// `path.normalize`: collapses `.` and `..` components lexically, keeps leading `..`, and
/// normalises an empty relative path to `.`.
fn normalize_lexical(path: &Path) -> PathBuf {
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Prefix(prefix) => normalized.push(prefix.as_os_str()),
            Component::RootDir => normalized.push(std::path::MAIN_SEPARATOR.to_string()),
            Component::CurDir => {}
            Component::ParentDir => {
                if !normalized.pop() && normalized.as_os_str().is_empty() {
                    normalized.push("..");
                }
            }
            Component::Normal(part) => normalized.push(part),
        }
    }
    if normalized.as_os_str().is_empty() && !path.is_absolute() {
        normalized.push(".");
    }
    normalized
}

/// Whether `<root>/<skill>/SKILL.md` exists. `existsSync` counts any file type, including a
/// directory named `SKILL.md`.
fn local_skill_exists(root: &Path, skill: &str) -> bool {
    root.join(skill).join("SKILL.md").exists()
}

/// The skill problems of one board's working phases, in phase order, with the local
/// `factory-skills` root the original's `localSkillsPath` parameter takes.
pub fn find_board_skill_problems(
    board: &Board,
    code_skills: &[String],
    local_root: Option<&Path>,
    project_skills: &HashSet<String>,
) -> Vec<String> {
    let mut problems = Vec::new();
    for phase in board.phases() {
        let Some(runner) = phase
            .runner
            .as_ref()
            .filter(|_| phase.kind == PhaseKind::Working)
        else {
            continue;
        };
        let Some(skill) = runner.skill.as_deref().filter(|skill| !skill.is_empty()) else {
            continue;
        };
        let place = format!("Board '{}' phase '{}'", board.id(), phase.key);
        let found = code_skills.iter().any(|name| name == skill)
            || FACTORY_SKILL_NAMES.contains(&skill)
            || project_skills.contains(skill)
            || local_root.is_some_and(|root| local_skill_exists(root, skill));
        if !found {
            problems.push(format!(
                "{place} runs skill '{skill}', but no such skill exists. Pass it in MastraFactory({{ skills }}), add factory-skills/{skill}/SKILL.md, or create it in Settings › Skills."
            ));
        } else if REVIEW_ONLY_FACTORY_SKILLS.contains(&skill) && runner.context != "review" {
            problems.push(format!(
                "{place} runs review skill '{skill}' in the '{}' context; review skills only load in the 'review' context.",
                runner.context
            ));
        }
    }
    problems
}
