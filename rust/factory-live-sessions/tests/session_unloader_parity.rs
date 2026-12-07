//! Replays `parity/session_unloader.json`, captured from `@mastra/factory`
//! `SessionUnloader` with a fake controller and fake sessions (node 20, the capture script
//! kept in `/tmp/unloader-capture`). Every scenario uses a 1000 ms idle timeout and a 60 ms
//! sweep interval. Each step's clock, its settle/invalidate/delete/warn calls, and its
//! result must match the capture exactly.

use std::collections::BTreeMap;
use std::error::Error;
use std::path::PathBuf;

use factory_live_sessions::session_unloader::{
    ReleaseResult, SessionUnloader, UnloadHost, holds_running_process,
};
use mastra_sessions::unloader::UnloadTiming;
use serde_json::{Value, json};

type TestResult = Result<(), Box<dyn Error>>;

const IDLE_MS: f64 = 1000.0;
const SWEEP_INTERVAL_MS: f64 = 60.0;

fn load() -> Result<Value, Box<dyn Error>> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("parity")
        .join("session_unloader.json");
    Ok(serde_json::from_str(&std::fs::read_to_string(path)?)?)
}

fn str_field<'a>(value: &'a Value, key: &str) -> Result<&'a str, Box<dyn Error>> {
    value
        .get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| format!("missing string field {key}").into())
}

fn u64_field(value: &Value, key: &str) -> Result<u64, Box<dyn Error>> {
    value
        .get(key)
        .and_then(Value::as_u64)
        .ok_or_else(|| format!("missing number field {key}").into())
}

fn flag(value: &Value) -> Result<bool, Box<dyn Error>> {
    value.as_bool().ok_or_else(|| "expected a boolean".into())
}

/// A fake session's state, as the capture's `fresh()` defaults plus per-scenario overrides.
struct FakeState {
    stream_active: bool,
    pending: bool,
    running: bool,
    sandbox_status: String,
    process_running: bool,
    probe_throws: bool,
}

impl FakeState {
    fn fresh() -> Self {
        Self {
            stream_active: false,
            pending: false,
            running: false,
            sandbox_status: "stopped".to_owned(),
            process_running: false,
            probe_throws: false,
        }
    }

    fn set(&mut self, field: &str, value: &Value) -> Result<(), Box<dyn Error>> {
        match field {
            "streamActive" => self.stream_active = flag(value)?,
            "pending" => self.pending = flag(value)?,
            "running" => self.running = flag(value)?,
            "processRunning" => self.process_running = flag(value)?,
            "probeThrows" => self.probe_throws = flag(value)?,
            "sandboxStatus" => {
                self.sandbox_status = value.as_str().ok_or("sandboxStatus string")?.to_owned();
            }
            other => return Err(format!("unknown session field {other}").into()),
        }
        Ok(())
    }
}

/// The controller and sessions the capture faked, recording the same call log entries.
#[derive(Default)]
struct FakeHost {
    sessions: BTreeMap<String, FakeState>,
    log: Vec<Value>,
    settle_throws: bool,
    invalidate_throws: bool,
    delete_throws: bool,
    refuse_delete: bool,
}

impl FakeHost {
    fn from_options(options: &Value) -> Self {
        let flag_of = |key: &str| options.get(key).and_then(Value::as_bool).unwrap_or(false);
        Self {
            settle_throws: flag_of("settleThrows"),
            invalidate_throws: flag_of("invalidateThrows"),
            delete_throws: flag_of("deleteThrows"),
            refuse_delete: options.get("deleteResult") == Some(&Value::Bool(false)),
            ..Self::default()
        }
    }
}

impl UnloadHost for FakeHost {
    fn has_work(&self, session_id: &str) -> bool {
        self.sessions
            .get(session_id)
            .is_some_and(|s| s.stream_active || s.pending || s.running)
    }

    fn runs_process(&mut self, session_id: &str) -> Result<bool, String> {
        let Some(state) = self.sessions.get(session_id) else {
            return Ok(false);
        };
        holds_running_process(&state.sandbox_status, true, || {
            if state.probe_throws {
                Err("probe boom".to_owned())
            } else {
                Ok(vec![state.process_running])
            }
        })
    }

    fn settle(&mut self, session_id: &str) -> Result<(), String> {
        self.log
            .push(json!({"call": "settle", "sessionId": session_id}));
        if self.settle_throws {
            return Err("settle boom".to_owned());
        }
        Ok(())
    }

    fn invalidate(&mut self, session_id: &str) -> Result<(), String> {
        self.log
            .push(json!({"call": "invalidate", "sessionId": session_id}));
        if self.invalidate_throws {
            return Err("invalidate boom".to_owned());
        }
        Ok(())
    }

    fn delete_session(&mut self, session_id: &str) -> Result<bool, String> {
        self.log
            .push(json!({"call": "deleteSession", "sessionId": session_id}));
        if self.delete_throws {
            return Err("delete boom".to_owned());
        }
        Ok(!self.refuse_delete)
    }

    fn warn(&mut self, message: &str, session_id: &str, error: &str) {
        self.log
            .push(json!({"warn": message, "sessionId": session_id, "error": error}));
    }
}

fn release_name(outcome: ReleaseResult) -> &'static str {
    match outcome {
        ReleaseResult::NotLoaded => "not-loaded",
        ReleaseResult::Unloaded => "unloaded",
        ReleaseResult::Deferred => "deferred",
    }
}

/// One scenario's world: the fake host, the unloader under test, and the fake clock.
struct Replay {
    host: FakeHost,
    unloader: SessionUnloader,
    clock: u64,
}

impl Replay {
    /// Applies one captured op; returns the op's `result` when it has one.
    fn apply(&mut self, op: &Value) -> Result<Option<Value>, Box<dyn Error>> {
        let kind = str_field(op, "op")?;
        if kind == "advance" {
            self.clock += u64_field(op, "ms")?;
            return Ok(None);
        }
        if kind == "sweep" {
            let unloaded = self.unloader.sweep(&mut self.host, self.clock);
            return Ok(Some(json!(unloaded)));
        }
        let id = str_field(op, "id")?;
        match kind {
            "create" => {
                let mut state = FakeState::fresh();
                if let Some(fields) = op.get("state").and_then(Value::as_object) {
                    for (field, value) in fields {
                        state.set(field, value)?;
                    }
                }
                self.host.sessions.insert(id.to_owned(), state);
                self.unloader.on_session_created(id, self.clock);
                Ok(None)
            }
            "set" => {
                let field = str_field(op, "field")?;
                let value = op.get("value").ok_or("set value")?;
                let state = self
                    .host
                    .sessions
                    .get_mut(id)
                    .ok_or("set on unknown session")?;
                state.set(field, value)?;
                Ok(None)
            }
            "event" => {
                self.unloader
                    .on_event(id, str_field(op, "type")?, self.clock);
                Ok(None)
            }
            "touch" => {
                self.unloader.touch(id, self.clock);
                Ok(None)
            }
            "watch" => {
                self.unloader.watch(id);
                Ok(None)
            }
            "unwatch" => {
                self.unloader.unwatch(id, self.clock);
                Ok(None)
            }
            "release" => {
                let outcome = self.unloader.unload_released(&mut self.host, id);
                Ok(Some(json!(release_name(outcome))))
            }
            "loaded" => Ok(Some(json!(self.unloader.is_loaded(id)))),
            "external_delete" => {
                let deleted = self.host.delete_session(id)?;
                if deleted {
                    self.unloader.on_session_deleted(id);
                }
                Ok(Some(json!(deleted)))
            }
            other => Err(format!("unknown op {other}").into()),
        }
    }
}

fn replay_scenario(scenario: &Value) -> TestResult {
    let name = str_field(scenario, "name")?;
    let options = scenario.get("options").ok_or("scenario options")?;
    let timing = UnloadTiming::new(IDLE_MS, SWEEP_INTERVAL_MS)?;
    let mut replay = Replay {
        host: FakeHost::from_options(options),
        unloader: SessionUnloader::new(timing),
        clock: 0,
    };
    let steps = scenario
        .get("steps")
        .and_then(Value::as_array)
        .ok_or("scenario steps")?;
    for (index, step) in steps.iter().enumerate() {
        let result = replay.apply(step)?;
        let calls = Value::Array(std::mem::take(&mut replay.host.log));
        let expected_now = u64_field(step, "now")?;
        let expected_calls = step.get("calls").ok_or("step calls")?;
        let expected_result = step.get("result").cloned();
        if replay.clock != expected_now || &calls != expected_calls || result != expected_result {
            return Err(format!(
                "{name} step {index}: expected now {expected_now}, calls {expected_calls}, \
                 result {expected_result:?}; got now {}, calls {calls}, result {result:?}",
                replay.clock
            )
            .into());
        }
    }
    Ok(())
}

#[test]
fn session_unloader_replays_capture() -> TestResult {
    let fixture = load()?;
    let scenarios = fixture
        .get("scenarios")
        .and_then(Value::as_array)
        .ok_or("fixture scenarios")?;
    if scenarios.is_empty() {
        return Err("fixture holds no scenarios".into());
    }
    for scenario in scenarios {
        replay_scenario(scenario)?;
    }
    Ok(())
}
