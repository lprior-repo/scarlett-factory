use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};

use crate::linear::error::LinearError;

pub const TEAM_SOURCE_PREFIX: &str = "linear-team:";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SplitSources {
    pub project_ids: Vec<String>,
    pub team_ids: Vec<String>,
}

pub fn encode_team_source_id(team_id: &str) -> String {
    format!("{TEAM_SOURCE_PREFIX}{team_id}")
}

pub fn is_team_source_id(source_id: &str) -> bool {
    source_id.starts_with(TEAM_SOURCE_PREFIX)
}

pub fn split_source_ids(source_ids: &[String]) -> SplitSources {
    let mut project_ids = Vec::new();
    let mut team_ids = Vec::new();
    for id in source_ids {
        match id.strip_prefix(TEAM_SOURCE_PREFIX) {
            Some(team) => team_ids.push(team.to_owned()),
            None => project_ids.push(id.clone()),
        }
    }
    SplitSources {
        project_ids,
        team_ids,
    }
}

fn sorted_unique(values: &[String]) -> Vec<&str> {
    let mut out: Vec<&str> = values.iter().map(String::as_str).collect();
    out.sort_unstable();
    out.dedup();
    out
}

pub fn source_set_fingerprint(source_ids: &[String], attribution_source_ids: &[String]) -> String {
    let scope = serde_json::json!({
        "sourceIds": sorted_unique(source_ids),
        "attributionSourceIds": sorted_unique(attribution_source_ids),
    });
    URL_SAFE_NO_PAD.encode(Sha256::digest(scope.to_string().as_bytes()))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Resume {
    Start,
    Done,
    After(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResumeState {
    pub projects: Resume,
    pub teams: Resume,
}

pub fn decode_list_cursor(
    cursor: Option<&str>,
    source_ids: &[String],
    attribution_source_ids: &[String],
) -> Result<ResumeState, LinearError> {
    let split = split_source_ids(source_ids);
    let Some(cursor) = cursor.filter(|c| !c.is_empty()) else {
        return Ok(ResumeState {
            projects: if split.project_ids.is_empty() {
                Resume::Done
            } else {
                Resume::Start
            },
            teams: if split.team_ids.is_empty() {
                Resume::Done
            } else {
                Resume::Start
            },
        });
    };
    let invalid = || LinearError::InvalidCursor;
    let bytes = decode_base64url_lenient(cursor).ok_or_else(invalid)?;
    let parsed: serde_json::Value = serde_json::from_slice(&bytes).map_err(|_| invalid())?;
    let obj = parsed.as_object().ok_or_else(invalid)?;
    let version_ok = obj.get("v").and_then(serde_json::Value::as_u64) == Some(1);
    let fingerprint_ok = obj.get("sourceSet").and_then(serde_json::Value::as_str)
        == Some(source_set_fingerprint(source_ids, attribution_source_ids).as_str());
    if !(version_ok && fingerprint_ok) {
        return Err(invalid());
    }
    Ok(ResumeState {
        projects: resume_from_value(obj.get("projects"), &invalid)?,
        teams: resume_from_value(obj.get("teams"), &invalid)?,
    })
}

fn resume_from_value(
    value: Option<&serde_json::Value>,
    invalid: &impl Fn() -> LinearError,
) -> Result<Resume, LinearError> {
    match value {
        Some(serde_json::Value::Null) => Ok(Resume::Done),
        Some(serde_json::Value::String(s)) => Ok(Resume::After(s.clone())),
        _ => Err(invalid()),
    }
}

pub fn encode_list_cursor(
    projects: Option<&str>,
    teams: Option<&str>,
    source_ids: &[String],
    attribution_source_ids: &[String],
) -> Option<String> {
    if projects.is_none() && teams.is_none() {
        return None;
    }
    let state = serde_json::json!({
        "v": 1,
        "sourceSet": source_set_fingerprint(source_ids, attribution_source_ids),
        "projects": projects,
        "teams": teams,
    });
    let text = state.to_string();
    Some(URL_SAFE_NO_PAD.encode(text.as_bytes()))
}

fn decode_base64url_lenient(input: &str) -> Option<Vec<u8>> {
    let mut cleaned: String = input
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .collect();
    if cleaned.len() % 4 == 1 {
        cleaned.pop();
    }
    match URL_SAFE_NO_PAD.decode(cleaned) {
        Ok(decoded) => Some(decoded),
        Err(_) => None,
    }
}

pub fn dedupe_issues<T>(
    issues: Vec<T>,
    id_of: impl Fn(&T) -> &str,
    source_of: impl Fn(&T) -> Option<&str>,
) -> Vec<T> {
    let is_project_source =
        |source: Option<&str>| source.is_some_and(|s| !s.is_empty() && !is_team_source_id(s));
    let mut winners: HashMap<&str, (usize, bool)> = HashMap::new();
    for (index, issue) in issues.iter().enumerate() {
        let project_source = is_project_source(source_of(issue));
        match winners.get(id_of(issue)).copied() {
            None => {
                winners.insert(id_of(issue), (index, project_source));
            }
            Some((_, existing_project_source)) => {
                if project_source && !existing_project_source {
                    winners.insert(id_of(issue), (index, project_source));
                }
            }
        }
    }
    let mut keep: Vec<usize> = Vec::new();
    let mut seen: HashSet<&str> = HashSet::new();
    for issue in &issues {
        let id = id_of(issue);
        if seen.insert(id) {
            keep.extend(winners.get(id).map(|(index, _)| *index));
        }
    }
    let mut slots: Vec<Option<T>> = issues.into_iter().map(Some).collect();
    keep.into_iter()
        .filter_map(|index| match slots.get_mut(index) {
            Some(slot) => slot.take(),
            None => None,
        })
        .collect()
}
