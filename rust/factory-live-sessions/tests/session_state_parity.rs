//! Replays `parity/session_state.json`, captured from the real `@mastra/core`
//! `AgentController` session `state`: each scenario creates a session, subscribes to its
//! `state_changed` events, and runs `get`, `set`, `setIf` or `update` steps in order.

use std::error::Error;
use std::path::PathBuf;

use factory_live_sessions::session_state::{SessionState, StateChanged, Update};
use serde_json::{Map, Value, json};

type TestResult = Result<(), Box<dyn Error>>;

fn load() -> Result<Value, Box<dyn Error>> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("parity")
        .join("session_state.json");
    Ok(serde_json::from_str(&std::fs::read_to_string(path)?)?)
}

fn object(value: Option<&Value>) -> Result<Map<String, Value>, Box<dyn Error>> {
    match value {
        None | Some(Value::Null) => Ok(Map::new()),
        Some(Value::Object(map)) => Ok(map.clone()),
        Some(other) => Err(format!("expected object, got {other}").into()),
    }
}

fn event_json(event: &StateChanged) -> Value {
    json!({ "state": event.state, "changedKeys": event.changed_keys })
}

/// Runs one step and returns its observable output in the fixture's shape.
fn step(state: &mut SessionState, op: &Value) -> Result<Value, Box<dyn Error>> {
    let mut events = Vec::new();
    let mut emit = |event: StateChanged| events.push(event_json(&event));
    let mut out = Map::new();
    match op.get("op").and_then(Value::as_str).ok_or("step op")? {
        "get" => {
            out.insert("state".to_owned(), Value::Object(state.get().clone()));
        }
        "set" => state.set(object(op.get("updates"))?, &mut emit),
        "setIf" => {
            let allow = op.get("allow").and_then(Value::as_bool).ok_or("allow")?;
            let applied = state.set_if(object(op.get("updates"))?, || allow, &mut emit);
            out.insert("applied".to_owned(), json!(applied));
        }
        "update" => {
            let updates = match op.get("updates") {
                None | Some(Value::Null) => None,
                Some(value) => Some(object(Some(value))?),
            };
            let result = op.get("result").cloned().unwrap_or(Value::Null);
            let returned = state.update(
                |_| Update {
                    updates: updates.clone(),
                    result: result.clone(),
                },
                &mut emit,
            );
            out.insert("result".to_owned(), returned);
        }
        other => return Err(format!("unknown op {other}").into()),
    }
    out.insert("events".to_owned(), Value::Array(events));
    Ok(Value::Object(out))
}

fn replay(scenario: &Value) -> Result<(Vec<Value>, Value), Box<dyn Error>> {
    let steps = scenario
        .get("steps")
        .and_then(Value::as_array)
        .ok_or("scenario steps")?;
    let mut state = SessionState::new(Map::new());
    let mut out = Vec::new();
    for op in steps {
        out.push(step(&mut state, op)?);
    }
    Ok((out, Value::Object(state.get().clone())))
}

#[test]
fn session_state_replays_captured_controller() -> TestResult {
    let fixture = load()?;
    let scenarios = fixture
        .get("scenarios")
        .and_then(Value::as_array)
        .ok_or("fixture scenarios")?;
    if scenarios.is_empty() {
        return Err("fixture has no scenarios".into());
    }
    for scenario in scenarios {
        let name = scenario.get("name").and_then(Value::as_str).ok_or("name")?;
        let expected = scenario.get("expected").ok_or("expected")?;
        let final_state = scenario.get("finalState").ok_or("finalState")?;
        let (actual, actual_final) = replay(scenario)?;
        if Value::Array(actual) != *expected || actual_final != *final_state {
            return Err(format!("{name}: state replay diverged from the capture").into());
        }
    }
    Ok(())
}
