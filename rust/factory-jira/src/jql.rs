//! Port of `integrations/jira/intake-jql.js`: intake JQL for selected projects,
//! optionally narrowed by labels. Returns `None` when no usable project remains
//! so callers skip the request instead of reading the whole site.

use std::collections::HashSet;

/// One project's read scope: `include` is `None` for every issue in the project,
/// otherwise only issues carrying one of the listed labels.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JqlScope {
    pub project_id: String,
    pub include: Option<Vec<String>>,
    pub exclude: Vec<String>,
}

/// Unfiltered scopes for plain project ids.
pub fn unfiltered_scopes(project_ids: &[String]) -> Vec<JqlScope> {
    project_ids
        .iter()
        .map(|project_id| JqlScope {
            project_id: project_id.clone(),
            include: None,
            exclude: Vec::new(),
        })
        .collect()
}

/// Numeric ids pass bare, keys are quoted, and anything outside `[A-Za-z0-9_]` is dropped.
fn safe_project(project_id: &str) -> Option<String> {
    let id = project_id.trim();
    if id.is_empty() || !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
        return None;
    }
    if id.chars().all(|c| c.is_ascii_digit()) {
        Some(id.to_owned())
    } else {
        Some(format!("\"{id}\""))
    }
}

/// Quote labels for JQL, stripping the characters that could break out of the string.
fn safe_labels(labels: &[String]) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut quoted = Vec::new();
    for label in labels {
        let cleaned: String = label
            .trim()
            .chars()
            .filter(|c| *c != '"' && *c != '\\')
            .collect();
        if cleaned.is_empty() {
            continue;
        }
        if seen.insert(cleaned.clone()) {
            quoted.push(format!("\"{cleaned}\""));
        }
    }
    quoted
}

/// Build the intake JQL for `scopes`, optionally narrowed to issues carrying one
/// of `labels`. `scopes` of `None` reads every project.
pub fn build_intake_jql(scopes: Option<&[JqlScope]>, labels: Option<&[String]>) -> Option<String> {
    let mut clauses: Vec<String> = Vec::new();
    if let Some(scopes) = scopes {
        let mut plain: Vec<String> = Vec::new();
        let mut filtered: Vec<String> = Vec::new();
        for scope in scopes {
            let Some(project) = safe_project(&scope.project_id) else {
                continue;
            };
            let exclude = safe_labels(&scope.exclude);
            match &scope.include {
                None => {
                    if exclude.is_empty() {
                        plain.push(project);
                    } else {
                        filtered.push(format!(
                            "(project = {project} AND (labels IS EMPTY OR labels NOT IN ({})))",
                            exclude.join(", ")
                        ));
                    }
                }
                Some(include) => {
                    let include = safe_labels(include);
                    if include.is_empty() {
                        continue;
                    }
                    let older = if exclude.is_empty() {
                        String::new()
                    } else {
                        format!(" AND labels NOT IN ({})", exclude.join(", "))
                    };
                    filtered.push(format!(
                        "(project = {project} AND labels IN ({}){older})",
                        include.join(", ")
                    ));
                }
            }
        }
        let mut unique_plain: Vec<String> = Vec::new();
        for project in plain {
            if !unique_plain.contains(&project) {
                unique_plain.push(project);
            }
        }
        let mut project_clauses: Vec<String> = Vec::new();
        if !unique_plain.is_empty() {
            project_clauses.push(format!("project IN ({})", unique_plain.join(", ")));
        }
        project_clauses.extend(filtered);
        match project_clauses.len() {
            0 => return None,
            1 => clauses.push(project_clauses.swap_remove(0)),
            _ => clauses.push(format!("({})", project_clauses.join(" OR "))),
        }
    }
    clauses.push("statusCategory != Done".to_owned());
    let narrowed = safe_labels(labels.unwrap_or(&[]));
    if !narrowed.is_empty() {
        clauses.push(format!("labels IN ({})", narrowed.join(", ")));
    }
    Some(format!("{} ORDER BY updated DESC", clauses.join(" AND ")))
}
