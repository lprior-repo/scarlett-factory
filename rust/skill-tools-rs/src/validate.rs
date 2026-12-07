//! Validate a portable skill folder (port of `quick_validate.py`).

use std::collections::BTreeSet;
use std::path::Path;
use std::sync::OnceLock;

use anyhow::Result;
use regex::Regex;

use crate::util::{SkillFormatError, parse_skill_md, skill_md_path};

const ALLOWED_FRONTMATTER: [&str; 6] = [
    "name",
    "description",
    "license",
    "compatibility",
    "metadata",
    "allowed-tools",
];

fn name_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"^[a-z0-9]+(?:-[a-z0-9]+)*$")
            .unwrap_or_else(|_| Regex::new("$^").unwrap_or_else(|_| std::process::abort()))
    })
}

/// Returns the validation errors; an empty list means the skill is valid.
pub fn validate_skill(path: &Path) -> Result<Vec<String>> {
    let mut errors = Vec::new();
    let skill_file = skill_md_path(path);
    let parsed = match parse_skill_md(&skill_file) {
        Ok(parsed) => parsed,
        Err(error) => {
            return match error.downcast_ref::<SkillFormatError>() {
                Some(format) => Ok(vec![format.to_string()]),
                None => Err(error),
            };
        }
    };
    let keys: BTreeSet<&str> = parsed.frontmatter.keys().map(String::as_str).collect();
    let allowed: BTreeSet<&str> = ALLOWED_FRONTMATTER.into_iter().collect();
    let unknown: Vec<&str> = keys.difference(&allowed).copied().collect();
    if !unknown.is_empty() {
        errors.push(format!(
            "unsupported portable frontmatter keys: {}",
            unknown.join(", ")
        ));
    }
    if parsed.name.is_empty() {
        errors.push("missing required frontmatter field: name".to_string());
    } else if !name_regex().is_match(&parsed.name) {
        errors.push("name must be lowercase kebab-case".to_string());
    }
    if parsed.description.is_empty() {
        errors.push("missing required frontmatter field: description".to_string());
    } else {
        if parsed.description.chars().count() > 1024 {
            errors.push("description must be 1024 characters or fewer".to_string());
        }
        if parsed.description.contains('<') || parsed.description.contains('>') {
            errors.push("description must not contain placeholder angle brackets".to_string());
        }
        if parsed.description.split_whitespace().count() < 6 {
            errors.push("description is too short to be useful trigger guidance".to_string());
        }
    }
    let compatibility_length = parsed
        .frontmatter
        .get("compatibility")
        .map(|value| crate::pyval::py_str(value).chars().count());
    if compatibility_length.is_some_and(|length| length > 500) {
        errors.push("compatibility must be 500 characters or fewer".to_string());
    }
    if parsed.body.trim().is_empty() {
        errors.push("SKILL.md body must not be empty".to_string());
    }
    Ok(errors)
}
