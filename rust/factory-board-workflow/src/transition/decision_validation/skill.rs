//! The `invokeSkill` decision shape and its `goal` object.

use serde_json::{Map, Value};

use super::fields::{
    Result, bounded, exact_keys, fail, idempotency_key, is_integer_in, object, optional_bool,
    optional_bounded, put, put_opt, with_type,
};
use super::patterns::{is_identifier, is_skill_name};
use super::vocab::MAX_GOAL_RUNS;

const INVOKE_SKILL_KEYS: &[&str] = &[
    "type",
    "idempotencyKey",
    "role",
    "skillName",
    "prompt",
    "arguments",
    "precedingMessage",
    "cancelInFlight",
    "startsAfterOwnMove",
    "untrustedPullRequestEvent",
    "resume",
    "goal",
];

pub(super) fn invoke_skill(map: &Map<String, Value>) -> Result<Value> {
    exact_keys(map, INVOKE_SKILL_KEYS, "Factory invoke skill decision")?;
    if map.get("skillName").is_none() == map.get("prompt").is_none() {
        return fail("Factory skill invocation needs exactly one of skillName or prompt.");
    }
    let args = optional_bounded(map.get("arguments"), "Factory skill arguments", 4096, None)?;
    let preceding = optional_bounded(
        map.get("precedingMessage"),
        "Factory skill preceding message",
        8192,
        None,
    )?;
    let cancel = optional_bool(
        map.get("cancelInFlight"),
        "Factory skill cancelInFlight must be a boolean.",
    )?;
    let after_move = optional_bool(
        map.get("startsAfterOwnMove"),
        "Factory skill startsAfterOwnMove must be a boolean.",
    )?;
    let untrusted = optional_bool(
        map.get("untrustedPullRequestEvent"),
        "Factory skill untrustedPullRequestEvent must be a boolean.",
    )?;
    let resume = optional_bool(map.get("resume"), "Factory skill resume must be a boolean.")?;
    if resume == Some(true) && map.get("skillName").is_none() {
        return fail("Factory skill resume requires skillName.");
    }
    let goal = map.get("goal").map(invoke_skill_goal).transpose()?;
    let mut out = with_type("invokeSkill");
    put(&mut out, "idempotencyKey", idempotency_key(map)?);
    put(
        &mut out,
        "role",
        bounded(
            map.get("role"),
            "Factory skill role",
            32,
            Some(is_identifier),
        )?,
    );
    put_skill_target(&mut out, map, resume)?;
    put_opt(&mut out, "arguments", args);
    put_opt(&mut out, "precedingMessage", preceding);
    if cancel == Some(true) {
        put(&mut out, "cancelInFlight", true);
    }
    if after_move == Some(true) {
        put(&mut out, "startsAfterOwnMove", true);
    }
    if untrusted == Some(true) {
        put(&mut out, "untrustedPullRequestEvent", true);
    }
    put_opt(&mut out, "goal", goal);
    Ok(Value::Object(out))
}

/// Either a literal `prompt`, or a `skillName` (with `resume` only when it is set).
fn put_skill_target(
    out: &mut Map<String, Value>,
    map: &Map<String, Value>,
    resume: Option<bool>,
) -> Result<()> {
    match map.get("skillName") {
        None => put(
            out,
            "prompt",
            bounded(map.get("prompt"), "Factory skill prompt", 8192, None)?,
        ),
        Some(name) => {
            put(
                out,
                "skillName",
                bounded(Some(name), "Factory skill name", 128, Some(is_skill_name))?,
            );
            if resume == Some(true) {
                put(out, "resume", true);
            }
        }
    }
    Ok(())
}

fn invoke_skill_goal(value: &Value) -> Result<Value> {
    let map = object(value, "Factory skill goal must be an object.")?;
    exact_keys(map, &["objective", "maxRuns"], "Factory skill goal")?;
    let objective = bounded(
        map.get("objective"),
        "Factory skill goal objective",
        2000,
        None,
    )?;
    let mut out = Map::new();
    put(&mut out, "objective", objective);
    if let Some(runs) = map.get("maxRuns") {
        if !is_integer_in(runs, 1.0, MAX_GOAL_RUNS) {
            return fail("Factory skill goal maxRuns is invalid.");
        }
        put(&mut out, "maxRuns", runs.clone());
    }
    Ok(Value::Object(out))
}
