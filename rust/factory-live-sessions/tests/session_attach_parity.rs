//! Replays `parity/session_attach.json`, captured from the real `@mastra/core`
//! `AgentController.createSession` over an in-memory store. Each scenario is a sequence
//! of `createSession` calls on one controller; every call's bound thread (or refusal)
//! is compared exactly. The capture script is recorded in `rust/MAP.md`.

use std::collections::HashMap;
use std::error::Error;
use std::path::PathBuf;

use factory_live_sessions::session_attach::{
    Adjust, Attach, AttachError, AttachRequest, ThreadRow, check_session_resource, plan_existing,
    plan_fresh,
};
use serde_json::{Map, Value, json};

type TestResult = Result<(), Box<dyn Error>>;

/// The controller's configured resource, used when a call names none.
const DEFAULT_RESOURCE: &str = "res-default";
/// Observable id of a thread storage generated (the capture maps generated ids to this).
const GENERATED: &str = "<generated>";

struct Live {
    resource: String,
    thread: Option<String>,
}

fn load() -> Result<Value, Box<dyn Error>> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("parity")
        .join("session_attach.json");
    Ok(serde_json::from_str(&std::fs::read_to_string(path)?)?)
}

fn str_field<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value
        .get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
}

fn seed_rows(fixture: &Value) -> Result<Vec<ThreadRow>, Box<dyn Error>> {
    let rows = fixture
        .get("seed")
        .and_then(Value::as_array)
        .ok_or("fixture missing `seed`")?;
    rows.iter()
        .map(|row| {
            Ok(ThreadRow {
                id: str_field(row, "id").ok_or("seed id")?.to_owned(),
                resource_id: str_field(row, "resourceId")
                    .ok_or("seed resourceId")?
                    .to_owned(),
                updated_at_ms: row.get("at").and_then(Value::as_i64).ok_or("seed at")?,
                metadata: row
                    .get("metadata")
                    .and_then(Value::as_object)
                    .cloned()
                    .unwrap_or_else(Map::new),
            })
        })
        .collect()
}

fn scope_of(step: &Value) -> Vec<(String, Value)> {
    step.get("tags")
        .and_then(Value::as_object)
        .map(|tags| tags.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
        .unwrap_or_default()
}

fn thread_observable(thread: Option<&str>) -> Value {
    thread.map_or(Value::Null, |id| json!(id))
}

fn refusal(error: &AttachError) -> Value {
    let message = match error {
        AttachError::ThreadNotFound { thread_id } => format!("Thread not found: {thread_id}"),
        AttachError::SessionNotStarted { resource_id } => {
            format!("No session has been started for resource \"{resource_id}\"")
        }
        AttachError::SessionOtherResource { session_id } => {
            format!("Session {session_id} belongs to another resource")
        }
    };
    json!({ "ok": false, "error": message })
}

fn created_id(thread_id: Option<&str>) -> String {
    thread_id.map_or_else(|| GENERATED.to_owned(), str::to_owned)
}

/// Runs one `createSession` call against the registry. Returns the observable result.
fn call(
    threads: &[ThreadRow],
    lives: &mut HashMap<String, Live>,
    step: &Value,
) -> Result<Value, AttachError> {
    let requested_resource = str_field(step, "resourceId");
    let resource = requested_resource.unwrap_or(DEFAULT_RESOURCE);
    let session_id = str_field(step, "id").unwrap_or(resource);
    let scope = scope_of(step);
    let request = AttachRequest {
        thread_id: str_field(step, "threadId"),
        create_initial_thread: step
            .get("createInitialThread")
            .and_then(Value::as_bool)
            .unwrap_or(true),
        resume_only: step
            .get("resumeOnly")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        scope: &scope,
    };
    if let Some(live) = lives.get_mut(session_id) {
        check_session_resource(&live.resource, session_id, requested_resource)?;
        let adjust = plan_existing(threads, &live.resource, live.thread.as_deref(), request)?;
        match adjust {
            Adjust::Keep => {}
            Adjust::Switch { thread_id } => live.thread = Some(thread_id),
            Adjust::Create { thread_id } => live.thread = Some(created_id(thread_id.as_deref())),
        }
        return Ok(observe(&live.resource, live.thread.as_deref()));
    }
    let attach = plan_fresh(threads, resource, request)?;
    let thread = match attach {
        Attach::Bind { thread_id } => Some(thread_id),
        Attach::Create { thread_id } => Some(created_id(thread_id.as_deref())),
        Attach::Unbound => None,
    };
    lives.insert(
        session_id.to_owned(),
        Live {
            resource: resource.to_owned(),
            thread: thread.clone(),
        },
    );
    Ok(observe(resource, thread.as_deref()))
}

fn observe(resource: &str, thread: Option<&str>) -> Value {
    json!({
        "ok": true,
        "threadId": thread_observable(thread),
        "resourceId": resource,
    })
}

fn replay(threads: &[ThreadRow], scenario: &Value) -> Result<Vec<Value>, Box<dyn Error>> {
    let steps = scenario
        .get("steps")
        .and_then(Value::as_array)
        .ok_or("scenario missing `steps`")?;
    let mut lives = HashMap::new();
    let mut out = Vec::with_capacity(steps.len());
    for step in steps {
        out.push(match call(threads, &mut lives, step) {
            Ok(observed) => observed,
            Err(error) => refusal(&error),
        });
    }
    Ok(out)
}

#[test]
fn session_attach_replays_captured_controller() -> TestResult {
    let fixture = load()?;
    let threads = seed_rows(&fixture)?;
    let scenarios = fixture
        .get("scenarios")
        .and_then(Value::as_array)
        .ok_or("fixture missing `scenarios`")?;
    if scenarios.is_empty() {
        return Err("fixture has no scenarios".into());
    }
    for scenario in scenarios {
        let name = str_field(scenario, "name").ok_or("scenario name")?;
        let expected = scenario
            .get("expected")
            .and_then(Value::as_array)
            .ok_or("scenario missing `expected`")?;
        let actual = replay(&threads, scenario)?;
        if actual != *expected {
            return Err(format!("{name}: got {actual:?}, want {expected:?}").into());
        }
    }
    Ok(())
}
