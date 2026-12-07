//! The Red Queen blackboard: YAML persistence, task gates, and survivor/discard bookkeeping.

use std::fs;
use std::path::PathBuf;

use anyhow::{Result, anyhow, bail};
use serde_json::{Map, Value, json};

use crate::planner::{expand, now_timestamp};
use crate::redqueen_logic::{bool_of, int_of, list_of, str_of};

const BLACKBOARD_DIR: &str = "~/.local/share/liza";
const BLACKBOARD_FILE: &str = "blackboard.yml";

pub fn blackboard_path() -> PathBuf {
    expand(BLACKBOARD_DIR).join(BLACKBOARD_FILE)
}

fn kind(value: &Value) -> &'static str {
    match value {
        Value::Null => "nothing",
        Value::Bool(_) => "bool",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "list",
        Value::Object(_) => "record",
    }
}

/// The whole blackboard; an absent file is an empty record.
pub fn load() -> Result<Value> {
    let path = blackboard_path();
    if !path.exists() {
        return Ok(json!({}));
    }
    let parsed = fs::read_to_string(&path)
        .ok()
        .and_then(|raw| serde_saphyr::from_str::<Value>(&raw).ok());
    match parsed {
        None => bail!(
            "Blackboard corrupted — cannot parse {}. Use 'reset' to start fresh or restore from backup.",
            path.display()
        ),
        Some(value) if value.is_object() => Ok(value),
        Some(other) => bail!(
            "Blackboard corrupted — expected YAML record, got {}. Use 'reset' to start fresh.",
            kind(&other)
        ),
    }
}

/// Atomic save: write a sibling temp file, then rename over the blackboard.
pub fn save(blackboard: &Value) -> Result<()> {
    let path = blackboard_path();
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let temp = path.with_extension(format!("yml.tmp.{}", std::process::id()));
    let outcome = serde_saphyr::to_string(blackboard)
        .map_err(anyhow::Error::from)
        .and_then(|yaml| Ok(fs::write(&temp, yaml)?))
        .and_then(|()| Ok(fs::rename(&temp, &path)?));
    outcome.map_err(|error| {
        let _ = fs::remove_file(&temp);
        anyhow!("Failed to save blackboard: {error}")
    })
}

pub fn empty_blackboard() -> Value {
    json!({"tasks": {}, "findings": [], "beads_filed": []})
}

fn missing(task_id: &str) -> anyhow::Error {
    anyhow!("Task '{task_id}' not found")
}

pub fn get_task(blackboard: &Value, task_id: &str) -> Result<Value> {
    blackboard
        .get("tasks")
        .and_then(|tasks| tasks.get(task_id))
        .cloned()
        .ok_or_else(|| missing(task_id))
}

/// Load the blackboard, read one task.
pub fn read_task(task_id: &str) -> Result<Value> {
    get_task(&load()?, task_id)
}

/// Load, mutate one task, save (only when the mutation succeeds).
pub fn update_task<R>(task_id: &str, change: impl FnOnce(&mut Value) -> Result<R>) -> Result<R> {
    let mut blackboard = load()?;
    let task = blackboard
        .get_mut("tasks")
        .and_then(|tasks| tasks.get_mut(task_id))
        .ok_or_else(|| missing(task_id))?;
    let outcome = change(task)?;
    save(&blackboard)?;
    Ok(outcome)
}

/// Insert or replace a task, creating the `tasks` record when absent.
pub fn put_task(blackboard: &mut Value, task_id: &str, task: Value) -> Result<()> {
    let root = blackboard
        .as_object_mut()
        .ok_or_else(|| anyhow!("Blackboard corrupted — expected YAML record"))?;
    let tasks = root
        .entry("tasks")
        .or_insert_with(|| Value::Object(Map::new()));
    tasks
        .as_object_mut()
        .ok_or_else(|| anyhow!("Blackboard corrupted — tasks is not a record"))?
        .insert(task_id.to_owned(), task);
    Ok(())
}

pub fn new_task(spec_ref: &str, champion: &str) -> Value {
    json!({
        "status": "UNCLAIMED",
        "agent_id": null,
        "spec_ref": spec_ref,
        "champion": champion,
        "done_when": [],
        "generation": 0,
        "gen_active": false,
        "landscape": {},
        "zero_survivor_gens": 0,
        "survivors_total": 0,
        "findings": [],
        "beads_filed": [],
        "commit_sha": null,
        "validation_results": null,
        "review_decision": null,
        "created_at": now_timestamp(),
    })
}

// ── gates (pure field checks) ─────────────────────────────────────────────────

pub fn assert_can_submit(task: &Value) -> Result<()> {
    if str_of(task, "status") != "IN_PROGRESS" {
        bail!(
            "GATE BLOCKED assert-can-submit: status is '{}', expected 'IN_PROGRESS'",
            str_of(task, "status")
        );
    }
    if task.get("agent_id").is_none_or(Value::is_null) {
        bail!("GATE BLOCKED assert-can-submit: no agent_id set");
    }
    Ok(())
}

pub fn assert_can_review(task: &Value) -> Result<()> {
    if str_of(task, "status") != "READY_FOR_REVIEW" {
        bail!(
            "GATE BLOCKED assert-can-review: status is '{}', expected 'READY_FOR_REVIEW'",
            str_of(task, "status")
        );
    }
    if task.get("validation_results").is_none_or(Value::is_null) {
        bail!("GATE BLOCKED assert-can-review: no validation results exist");
    }
    Ok(())
}

pub fn assert_can_merge(task: &Value) -> Result<()> {
    if str_of(task, "status") != "APPROVED" {
        bail!(
            "GATE BLOCKED assert-can-merge: status is '{}', expected 'APPROVED'",
            str_of(task, "status")
        );
    }
    if str_of(task, "review_decision") != "APPROVED" {
        bail!(
            "GATE BLOCKED assert-can-merge: review decision is '{}', expected 'APPROVED'",
            str_of(task, "review_decision")
        );
    }
    Ok(())
}

/// Test files may only change with explicit permission.
pub fn assert_no_test_weakening(changed_files: &[String]) -> Result<()> {
    let touched: Vec<&str> = changed_files
        .iter()
        .map(String::as_str)
        .filter(|file| file.starts_with("test/") || file.starts_with("tests/"))
        .collect();
    if touched.is_empty() {
        return Ok(());
    }
    bail!(
        "GATE BLOCKED assert-no-test-weakening: test files modified without explicit permission: {}",
        touched.join(", ")
    )
}

/// The task is mid-generation: IN_PROGRESS with an active generation.
pub fn require_active_generation(task: &Value, command: &str) -> Result<()> {
    if str_of(task, "status") != "IN_PROGRESS" {
        bail!(
            "GATE BLOCKED {command}: status is '{}', expected 'IN_PROGRESS'",
            str_of(task, "status")
        );
    }
    if !bool_of(task, "gen_active") {
        bail!("GATE BLOCKED {command}: no active generation — call gen-start first");
    }
    Ok(())
}

// ── bookkeeping ───────────────────────────────────────────────────────────────

fn list_mut<'a>(task: &'a mut Value, key: &str) -> Result<&'a mut Vec<Value>> {
    task.get_mut(key)
        .and_then(Value::as_array_mut)
        .ok_or_else(|| anyhow!("Task is corrupted — '{key}' is not a list"))
}

pub fn append_done_when(task: &mut Value, check: Value) -> Result<()> {
    list_mut(task, "done_when")?.push(check);
    Ok(())
}

pub fn set_field(task: &mut Value, key: &str, value: Value) {
    task[key] = value;
}

fn dimension_data(task: &Value, dimension: &str) -> Value {
    task.get("landscape")
        .and_then(|landscape| landscape.get(dimension))
        .cloned()
        .unwrap_or_else(
            || json!({"tests_run": 0, "survivors": 0, "zero_gens": 0, "last_survivor_gen": -1}),
        )
}

fn store_dimension(task: &mut Value, dimension: &str, data: Value) {
    if !task.get("landscape").is_some_and(Value::is_object) {
        task["landscape"] = json!({});
    }
    task["landscape"][dimension] = data;
}

/// One more test ran in `dimension` and found nothing.
pub fn record_discard(task: &mut Value, dimension: &str) -> i64 {
    let mut data = dimension_data(task, dimension);
    let tests_run = int_of(&data, "tests_run") + 1;
    data["tests_run"] = json!(tests_run);
    store_dimension(task, dimension, data);
    tests_run
}

#[derive(Clone, Copy)]
pub struct Survivor<'a> {
    pub dimension: &'a str,
    pub severity: &'a str,
    pub title: &'a str,
    pub cmd: &'a str,
    pub expect_exit: i64,
    pub actual_exit: i64,
    pub stdout: &'a str,
    pub stderr: &'a str,
}

/// A bug was found: lock the regression in `done_when`, record the finding, update the landscape.
/// Returns the finding id (`GEN-<generation>-<n>`).
pub fn record_survivor(task: &mut Value, survivor: &Survivor<'_>) -> Result<String> {
    let generation = int_of(task, "generation");
    let finding_id = format!("GEN-{generation}-{}", list_of(task, "findings").len() + 1);
    let check = json!({
        "cmd": survivor.cmd,
        "expect_exit": survivor.expect_exit,
        "dimension": survivor.dimension,
        "generation": generation,
        "severity": survivor.severity,
        "finding_id": finding_id,
        "added_at": now_timestamp(),
    });
    let finding = json!({
        "id": finding_id,
        "generation": generation,
        "dimension": survivor.dimension,
        "severity": survivor.severity,
        "title": survivor.title,
        "cmd": survivor.cmd,
        "expect_exit": survivor.expect_exit,
        "actual_exit": survivor.actual_exit,
        "stdout": survivor.stdout,
        "stderr": survivor.stderr,
        "found_at": now_timestamp(),
    });
    append_done_when(task, check)?;
    list_mut(task, "findings")?.push(finding);

    let mut data = dimension_data(task, survivor.dimension);
    data["tests_run"] = json!(int_of(&data, "tests_run") + 1);
    data["survivors"] = json!(int_of(&data, "survivors") + 1);
    data["zero_gens"] = json!(0);
    data["last_survivor_gen"] = json!(generation);
    store_dimension(task, survivor.dimension, data);

    task["survivors_total"] = json!(int_of(task, "survivors_total") + 1);
    task["zero_survivor_gens"] = json!(0);
    Ok(finding_id)
}

pub fn record_bead(task: &mut Value, finding_id: &str, bead_output: &str) -> Result<()> {
    list_mut(task, "beads_filed")?.push(json!({
        "finding_id": finding_id,
        "bead_output": bead_output,
        "filed_at": now_timestamp(),
    }));
    Ok(())
}
