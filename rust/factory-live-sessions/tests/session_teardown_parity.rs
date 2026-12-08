//! Replays `parity/session_teardown.json`, captured from the real `@mastra/core`
//! `AgentController` `getSession` and `deleteSession` with a fake thread lock. Each
//! scenario runs create, get and delete steps on one controller. The expected log
//! entries are the teardown side (`lock.release`, `deleted-listener`); the create-side
//! `lock.acquire` entries are not ported here and are removed from the expected logs.

use std::cell::RefCell;
use std::error::Error;
use std::path::PathBuf;

use factory_live_sessions::live_sessions::{LiveSession, LiveSessions, PendingSuspension};
use factory_live_sessions::session_teardown::delete_session;
use serde_json::{Value, json};

type TestResult = Result<(), Box<dyn Error>>;

/// A materialized session reduced to what the registry and teardown read.
struct FakeSession {
    id: String,
    resource_id: String,
}

impl LiveSession for FakeSession {
    fn id(&self) -> &str {
        &self.id
    }
    fn is_running(&self) -> bool {
        false
    }
    fn thread_id(&self) -> Option<String> {
        None
    }
    fn project_id(&self) -> Option<String> {
        None
    }
    fn workspace_root(&self) -> Option<WorkspaceRoot> {
        None
    }
    fn pending_suspensions(&self) -> Vec<PendingSuspension> {
        Vec::new()
    }
}

fn load() -> Result<Value, Box<dyn Error>> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("parity")
        .join("session_teardown.json");
    Ok(serde_json::from_str(&std::fs::read_to_string(path)?)?)
}

fn str_field<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key).and_then(Value::as_str)
}

/// Runs one step and returns its observable result, plus the teardown log entries it produced.
fn step(
    registry: &mut LiveSessions<FakeSession>,
    op: &Value,
) -> Result<(Value, Vec<String>), Box<dyn Error>> {
    let log = RefCell::new(Vec::new());
    let result = match str_field(op, "op").ok_or("step op")? {
        "create" => {
            let resource = str_field(op, "resourceId").ok_or("create resourceId")?;
            let id = str_field(op, "id").unwrap_or(resource).to_owned();
            registry.track(
                FakeSession {
                    id: id.clone(),
                    resource_id: resource.to_owned(),
                },
                0,
            );
            json!({ "op": "create", "ok": true, "sessionId": id, "resourceId": resource, "threadId": "<set>" })
        }
        "get" => {
            let id = str_field(op, "id").ok_or("get id")?;
            match registry.session(id) {
                Some(s) => json!({ "op": "get", "found": true, "resourceId": s.resource_id }),
                None => json!({ "op": "get", "found": false, "resourceId": null }),
            }
        }
        "delete" => {
            let id = str_field(op, "id").ok_or("delete id")?;
            let deleted = delete_session(
                registry,
                id,
                |_session| {
                    log.borrow_mut().push("lock.release <thread>".to_owned());
                    Ok::<(), std::convert::Infallible>(())
                },
                |_session| log.borrow_mut().push("deleted-listener".to_owned()),
            )?;
            json!({ "op": "delete", "result": deleted })
        }
        other => return Err(format!("unknown op {other}").into()),
    };
    Ok((result, log.into_inner()))
}

fn replay(scenario: &Value) -> Result<Vec<Value>, Box<dyn Error>> {
    let steps = scenario
        .get("steps")
        .and_then(Value::as_array)
        .ok_or("scenario steps")?;
    let mut registry = LiveSessions::new();
    let mut out = Vec::new();
    for op in steps {
        let (result, log) = step(&mut registry, op)?;
        out.push(result);
        out.push(json!({ "log": log }));
    }
    Ok(out)
}

/// Drops create-side `lock.acquire` entries from the captured logs.
fn strip_acquire(expected: &[Value]) -> Vec<Value> {
    expected
        .iter()
        .map(|entry| match entry.get("log").and_then(Value::as_array) {
            Some(log) => json!({
                "log": log
                    .iter()
                    .filter(|l| !l.as_str().is_some_and(|s| s.starts_with("lock.acquire")))
                    .collect::<Vec<_>>()
            }),
            None => entry.clone(),
        })
        .collect()
}

#[test]
fn session_teardown_replays_captured_controller() -> TestResult {
    let fixture = load()?;
    let scenarios = fixture
        .get("scenarios")
        .and_then(Value::as_array)
        .ok_or("fixture scenarios")?;
    if scenarios.is_empty() {
        return Err("fixture has no scenarios".into());
    }
    for scenario in scenarios {
        let name = str_field(scenario, "name").ok_or("scenario name")?;
        let expected = scenario
            .get("expected")
            .and_then(Value::as_array)
            .ok_or("scenario expected")?;
        let actual = replay(scenario)?;
        let want = strip_acquire(expected);
        if actual != want {
            return Err(format!("{name}: got {actual:?}, want {want:?}").into());
        }
    }
    Ok(())
}
