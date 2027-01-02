use std::collections::HashSet;

use serde_json::Value;
use sqlx::PgPool;

use super::request::{Turns, parse_turns};
use super::stored::StoredAgentError;
use crate::units::contract::agent_api::stored_scope::StoredScope;

const MAX_ASSIGNED: usize = 64;
const MAX_INSTRUCTIONS: usize = 64 * 1024;
const MAX_SEARCH_TERMS: usize = 128;
const MAX_MATCHES: usize = 8;

pub(super) fn configured_skills(config: &Value) -> bool {
    let processors = &config["inputProcessors"];
    let Some(steps) = processors.as_array().or_else(|| processors["steps"].as_array()) else {
        return false;
    };
    let [step] = steps.as_slice() else { return false };
    step["type"] == "step"
        && step["step"]["providerId"] == "skills"
        && step["step"]["enabledPhases"] == serde_json::json!(["processInput"])
        && step["step"]["config"].as_object().is_some_and(|config| config.is_empty())
}

pub(super) fn search_limit(config: &Value) -> Option<usize> {
    let processors = &config["inputProcessors"];
    let steps = processors.as_array().or_else(|| processors["steps"].as_array())?;
    let [step] = steps.as_slice() else { return None };
    let step_config = &step["step"]["config"];
    let limit = match step_config.get("topK") {
        None => 3,
        Some(value) => usize::try_from(value.as_u64()?).ok()?,
    };
    (step["type"] == "step"
        && step["step"]["providerId"] == "skill-search"
        && step["step"]["enabledPhases"] == serde_json::json!(["processInput"])
        && step_config.as_object().is_some_and(|config| config.keys().all(|key| key == "topK"))
        && (1..=MAX_MATCHES).contains(&limit))
        .then_some(limit)
}

pub(super) async fn resolve(
    pool: &PgPool,
    scope: &StoredScope,
    config: &Value,
    input: &Value,
) -> Result<Vec<String>, StoredAgentError> {
    let assignments = &config["skills"];
    if assignments.is_null() || super::empty_container(assignments) {
        return Ok(Vec::new());
    }
    let entries = assignments.as_object().ok_or(StoredAgentError::Unsupported("skills"))?;
    if entries.len() > MAX_ASSIGNED || entries.values().any(|entry| entry["strategy"] == "live") {
        return Err(StoredAgentError::Unsupported("skills"));
    }
    let skills = crate::units::agents::skill_read::versioned(pool, scope, assignments, None)
        .await
        .map_err(|_| StoredAgentError::Internal)?;
    let selected = match search_limit(config) {
        Some(limit) => rank(skills, input, limit),
        None => skills,
    };
    instructions(selected)
}

fn instructions(skills: Vec<Value>) -> Result<Vec<String>, StoredAgentError> {
    let mut instructions = Vec::new();
    let mut bytes = 0;
    for mut skill in skills {
        let Value::String(text) = skill["instructions"].take() else { continue };
        if text.trim().is_empty() || instructions.contains(&text) {
            continue;
        }
        bytes += text.len();
        if bytes > MAX_INSTRUCTIONS {
            return Err(StoredAgentError::Unsupported("skill instruction budget"));
        }
        instructions.push(text);
    }
    Ok(instructions)
}

fn terms(text: &str) -> impl Iterator<Item = String> + '_ {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|term| (2..=64).contains(&term.len()))
        .map(str::to_lowercase)
}

fn rank(skills: Vec<Value>, input: &Value, limit: usize) -> Vec<Value> {
    let Turns::Native(turns) = parse_turns(input) else { return Vec::new() };
    let Some(user) = turns.iter().rfind(|turn| turn.role == "user") else { return Vec::new() };
    let wanted: HashSet<_> = user.parts.iter().filter_map(|part| part.text())
        .flat_map(terms).take(MAX_SEARCH_TERMS).collect();
    let mut ranked: Vec<_> = skills.into_iter().filter_map(|skill| {
        let matched: HashSet<_> = ["description", "name"].into_iter()
            .filter_map(|field| skill[field].as_str()).flat_map(terms)
            .filter(|term| wanted.contains(term)).collect();
        (!matched.is_empty()).then(|| (std::cmp::Reverse(matched.len()), skill))
    }).collect();
    ranked.sort_by(|(left_score, left), (right_score, right)| {
        left_score.cmp(right_score).then_with(|| {
            left["name"].as_str().cmp(&right["name"].as_str())
        }).then_with(|| left["id"].as_str().cmp(&right["id"].as_str()))
    });
    ranked.into_iter().take(limit).map(|(_, skill)| skill).collect()
}
