use std::collections::HashSet;
use std::ffi::OsStr;
use std::path::{Component, Path, PathBuf};

use crate::boards::board::Board;
use crate::boards::phase::PhaseKind;

const FACTORY_SKILL_NAMES: [&str; 12] = [
    "skill-writer",
    "test-reviewer",
    "rust-contract",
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

const REVIEW_ONLY_FACTORY_SKILLS: [&str; 5] = [
    "factory-gitlab-rereview",
    "factory-gitlab-review",
    "factory-rereview",
    "factory-review",
    "factory-self-review",
];

fn candidate_paths(base: &Path) -> Vec<PathBuf> {
    let mut candidates = vec![
        base.join("src").join("scarlett").join("factory-skills"),
        base.join("src")
            .join("scarlett")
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

pub fn resolve_local_factory_skills_path(base: &Path, bundled: Option<&Path>) -> Option<PathBuf> {
    candidate_paths(base)
        .into_iter()
        .find(|candidate| candidate.exists() && !is_bundled(candidate, bundled))
}

fn is_bundled(candidate: &Path, bundled: Option<&Path>) -> bool {
    bundled.is_some_and(|bundled| normalize_lexical(candidate) == normalize_lexical(bundled))
}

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

fn local_skill_exists(root: &Path, skill: &str) -> bool {
    root.join(skill).join("SKILL.md").exists()
}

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
                "{place} runs skill '{skill}', but no such skill exists. Pass it in ScarlettFactory({{ skills }}), add factory-skills/{skill}/SKILL.md, or create it in Settings › Skills."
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
