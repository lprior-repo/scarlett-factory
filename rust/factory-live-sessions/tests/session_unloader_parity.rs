//! Replays `parity/session_unloader.json`, captured from `@mastra/factory`
//! `SessionUnloader` with a fake controller and fake sessions (node 20, the capture script
//! kept in `/tmp/unloader-capture`). Every scenario uses a 1000 ms idle timeout and a 60 ms
//! sweep interval.
//!
//! The capture gates settle, invalidateSession, deleteSession and the process listing. Each
//! gate is a pause: the replay's host futures return `Pending` once at the same points, and
//! the driver applies the captured group of ops at each pause before resuming. Each step's
//! clock, its host calls, its pause count, its recorded groups and its result must match the
//! capture exactly.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::error::Error;
use std::path::PathBuf;
use std::pin::{Pin, pin};
use std::sync::{Mutex, PoisonError};
use std::task::{Context, Poll, Waker};

use factory_live_sessions::session_unloader::{
    ReleaseResult, SessionUnloader, UnloadHost, WatchToken, holds_running_process,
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

/// The capture's controller: fake sessions and the call log they write to.
#[derive(Default)]
struct HostState {
    sessions: BTreeMap<String, FakeState>,
    log: Vec<Value>,
}

struct FakeHost {
    state: Mutex<HostState>,
    settle_throws: bool,
    invalidate_throws: bool,
    delete_throws: bool,
    refuse_delete: bool,
}

/// One await of the original JS: pending on its first poll, ready on the next.
#[derive(Default)]
struct Pause {
    passed: bool,
}

impl Future for Pause {
    type Output = ();

    fn poll(mut self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<()> {
        if self.passed {
            Poll::Ready(())
        } else {
            self.passed = true;
            Poll::Pending
        }
    }
}

impl FakeHost {
    fn from_options(options: &Value) -> Self {
        let flag_of = |key: &str| options.get(key).and_then(Value::as_bool).unwrap_or(false);
        Self {
            state: Mutex::new(HostState::default()),
            settle_throws: flag_of("settleThrows"),
            invalidate_throws: flag_of("invalidateThrows"),
            delete_throws: flag_of("deleteThrows"),
            refuse_delete: options.get("deleteResult") == Some(&Value::Bool(false)),
        }
    }

    fn with<T>(&self, f: impl FnOnce(&mut HostState) -> T) -> T {
        let mut guard = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        f(&mut guard)
    }

    fn log(&self, entry: Value) {
        self.with(|s| s.log.push(entry));
    }

    fn log_len(&self) -> usize {
        self.with(|s| s.log.len())
    }

    fn log_since(&self, start: usize) -> Vec<Value> {
        self.with(|s| s.log[start..].to_vec())
    }

    /// `controller.deleteSession` without the gate: removes the session unless refused.
    fn remove_session(&self, session_id: &str) -> bool {
        if self.refuse_delete {
            return false;
        }
        self.with(|s| s.sessions.remove(session_id));
        true
    }

    /// The capture's `deleteNow`: an external deletion, logged like a controller delete.
    fn delete_now(&self, session_id: &str) -> bool {
        self.log(json!({"call": "deleteSession", "sessionId": session_id}));
        self.remove_session(session_id)
    }
}

impl UnloadHost for FakeHost {
    fn has_work(&self, session_id: &str) -> bool {
        self.with(|s| {
            s.sessions
                .get(session_id)
                .is_some_and(|f| f.stream_active || f.pending || f.running)
        })
    }

    async fn runs_process(&self, session_id: &str) -> Result<bool, String> {
        let Some(status) =
            self.with(|s| s.sessions.get(session_id).map(|f| f.sandbox_status.clone()))
        else {
            return Ok(false);
        };
        if status != "running" {
            return Ok(false);
        }
        Pause::default().await;
        let Some((process_running, probe_throws)) = self.with(|s| {
            s.sessions
                .get(session_id)
                .map(|f| (f.process_running, f.probe_throws))
        }) else {
            return Ok(false);
        };
        let listed = if probe_throws {
            Err("probe boom".to_owned())
        } else {
            Ok(vec![process_running])
        };
        holds_running_process(&status, true, || listed)
    }

    async fn settle(&self, session_id: &str) -> Result<(), String> {
        self.log(json!({"call": "settle", "sessionId": session_id}));
        Pause::default().await;
        if self.settle_throws {
            return Err("settle boom".to_owned());
        }
        Ok(())
    }

    async fn invalidate(&self, session_id: &str) -> Result<(), String> {
        self.log(json!({"call": "invalidate", "sessionId": session_id}));
        Pause::default().await;
        if self.invalidate_throws {
            return Err("invalidate boom".to_owned());
        }
        Ok(())
    }

    async fn delete_session(&self, session_id: &str) -> Result<bool, String> {
        self.log(json!({"call": "deleteSession", "sessionId": session_id}));
        Pause::default().await;
        if self.delete_throws {
            return Err("delete boom".to_owned());
        }
        Ok(self.remove_session(session_id))
    }

    fn warn(&self, message: &str, session_id: &str, error: &str) {
        self.log(json!({"warn": message, "sessionId": session_id, "error": error}));
    }
}

fn release_name(outcome: ReleaseResult) -> &'static str {
    match outcome {
        ReleaseResult::NotLoaded => "not-loaded",
        ReleaseResult::Unloaded => "unloaded",
        ReleaseResult::Deferred => "deferred",
    }
}

/// A top-level op's result, pause count and recorded groups (`None` for plain ops).
type TopRun = (Option<Value>, usize, Option<Vec<Value>>);

/// What a driven unload or sweep returned, with the groups applied at its pauses.
struct Driven<T> {
    value: T,
    pauses: usize,
    during: Vec<Value>,
}

/// The unloader under test, the fake host, the fake clock, and the watch tokens by name.
struct Replay {
    host: FakeHost,
    unloader: SessionUnloader,
    clock: Cell<u64>,
    tokens: RefCell<BTreeMap<String, (String, WatchToken)>>,
    /// Created sessions by their captured `ref`: the id and the load generation they got.
    refs: RefCell<BTreeMap<String, (String, u64)>>,
}

/// The captured groups of a driven op; an op without any has none.
fn groups_of(op: &Value) -> &[Value] {
    match op.get("during").and_then(Value::as_array) {
        Some(groups) => groups.as_slice(),
        None => &[],
    }
}

/// The op with its recorded `result`, if any; a stale result is dropped first.
fn with_result(op: &Value, result: Option<Value>) -> Value {
    let mut entry = op.clone();
    if let Some(map) = entry.as_object_mut() {
        map.remove("result");
        if let Some(result) = result {
            map.insert("result".to_owned(), result);
        }
    }
    entry
}

impl Replay {
    fn create(&self, op: &Value) -> Result<(), Box<dyn Error>> {
        let id = str_field(op, "id")?;
        let mut state = FakeState::fresh();
        if let Some(fields) = op.get("state").and_then(Value::as_object) {
            for (field, value) in fields {
                state.set(field, value)?;
            }
        }
        self.host.with(|s| s.sessions.insert(id.to_owned(), state));
        let generation = self.unloader.on_session_created(id, self.clock.get());
        if let Some(name) = op.get("ref").and_then(Value::as_str) {
            self.refs
                .borrow_mut()
                .insert(name.to_owned(), (id.to_owned(), generation));
        }
        Ok(())
    }

    fn set(&self, op: &Value) -> Result<(), Box<dyn Error>> {
        let id = str_field(op, "id")?;
        let field = str_field(op, "field")?;
        let value = op.get("value").ok_or("set value")?;
        self.host.with(|s| -> Result<(), Box<dyn Error>> {
            s.sessions
                .get_mut(id)
                .ok_or("set on unknown session")?
                .set(field, value)
        })
    }

    fn watch(&self, op: &Value) -> Result<(), Box<dyn Error>> {
        let id = str_field(op, "id")?;
        let token = str_field(op, "token")?;
        let handle = self.unloader.watch(id);
        self.tokens
            .borrow_mut()
            .insert(token.to_owned(), (id.to_owned(), handle));
        Ok(())
    }

    fn unwatch(&self, op: &Value) -> Result<(), Box<dyn Error>> {
        let token = str_field(op, "token")?;
        let mut tokens = self.tokens.borrow_mut();
        let (_, handle) = tokens.get_mut(token).ok_or("unwatch of unknown token")?;
        self.unloader.unwatch(handle, self.clock.get());
        Ok(())
    }

    fn token_session(&self, token: &str) -> Result<String, Box<dyn Error>> {
        let tokens = self.tokens.borrow();
        let (id, _) = tokens.get(token).ok_or("unwatch of unknown token")?;
        Ok(id.clone())
    }

    fn external_delete(&self, id: &str) -> bool {
        let generation = self.unloader.generation(id);
        let deleted = self.host.delete_now(id);
        if let (true, Some(generation)) = (deleted, generation) {
            self.unloader.on_session_deleted(id, generation);
        }
        deleted
    }

    /// A deletion callback for the session created under `ref`, delivered after its id was
    /// reloaded: the callback names the old load's generation.
    fn delete_callback(&self, name: &str) -> Result<(), Box<dyn Error>> {
        let refs = self.refs.borrow();
        let (id, generation) = refs.get(name).ok_or("delete_callback of unknown ref")?;
        self.unloader.on_session_deleted(id, *generation);
        Ok(())
    }

    /// Applies one op that runs without a pause; returns its result when it has one.
    fn apply(&self, op: &Value) -> Result<Option<Value>, Box<dyn Error>> {
        let now = self.clock.get();
        match str_field(op, "op")? {
            "advance" => {
                self.clock.set(now + u64_field(op, "ms")?);
                Ok(None)
            }
            "create" => self.create(op).map(|()| None),
            "set" => self.set(op).map(|()| None),
            "event" => {
                self.unloader
                    .on_event(str_field(op, "id")?, str_field(op, "type")?, now);
                Ok(None)
            }
            "touch" => {
                self.unloader.touch(str_field(op, "id")?, now);
                Ok(None)
            }
            "watch" => self.watch(op).map(|()| None),
            "unwatch" => self.unwatch(op).map(|()| None),
            "loaded" => Ok(Some(json!(self.unloader.is_loaded(str_field(op, "id")?)))),
            "external_delete" => Ok(Some(json!(self.external_delete(str_field(op, "id")?)))),
            "delete_callback" => self.delete_callback(str_field(op, "ref")?).map(|()| None),
            other => Err(format!("unknown op {other}").into()),
        }
    }

    /// Polls a pending unload or sweep. Each pause applies the next captured group, then
    /// resumes; a group past the captured ones is empty, as in the capture's `drive`.
    fn drive<F: Future>(
        &self,
        fut: F,
        groups: &[Value],
    ) -> Result<Driven<F::Output>, Box<dyn Error>> {
        let mut fut = pin!(fut);
        let mut cx = Context::from_waker(Waker::noop());
        let mut during: Vec<Value> = Vec::new();
        loop {
            if let Poll::Ready(value) = fut.as_mut().poll(&mut cx) {
                return Ok(Driven {
                    value,
                    pauses: during.len(),
                    during,
                });
            }
            let ops: &[Value] = match groups.get(during.len()) {
                Some(group) => group.as_array().ok_or("during group must be an array")?,
                None => &[],
            };
            let mut applied = Vec::with_capacity(ops.len());
            for op in ops {
                let result = self.apply(op)?;
                applied.push(with_result(op, result));
            }
            during.push(json!(applied));
        }
    }

    /// Runs one top-level op: returns its result, its pause count and its recorded groups.
    fn run_top(&self, op: &Value) -> Result<TopRun, Box<dyn Error>> {
        match str_field(op, "op")? {
            "release" => {
                let id = str_field(op, "id")?;
                let driven =
                    self.drive(self.unloader.unload_released(&self.host, id), groups_of(op))?;
                Ok((
                    Some(json!(release_name(driven.value))),
                    driven.pauses,
                    Some(driven.during),
                ))
            }
            "sweep" => {
                let clock = || self.clock.get();
                let driven = self.drive(self.unloader.sweep(&self.host, &clock), groups_of(op))?;
                Ok((
                    Some(json!(driven.value)),
                    driven.pauses,
                    Some(driven.during),
                ))
            }
            _ => Ok((self.apply(op)?, 0, None)),
        }
    }

    /// One captured step, rebuilt from the op: `now`, `pauses`, `calls` and the recorded
    /// groups or result are recomputed, and an unwatch records its token's session id.
    fn run_step(&self, op: &Value) -> Result<Value, Box<dyn Error>> {
        let before = self.host.log_len();
        let (result, pauses, during) = self.run_top(op)?;
        let mut step = with_result(op, result);
        let map = step.as_object_mut().ok_or("step must be an object")?;
        map.insert("now".to_owned(), json!(self.clock.get()));
        map.insert("pauses".to_owned(), json!(pauses));
        map.insert("calls".to_owned(), json!(self.host.log_since(before)));
        if let Some(during) = during {
            map.insert("during".to_owned(), json!(during));
        }
        if str_field(op, "op")? == "unwatch" {
            let session = self.token_session(str_field(op, "token")?)?;
            map.insert("id".to_owned(), json!(session));
        }
        Ok(step)
    }
}

fn replay_scenario(scenario: &Value) -> TestResult {
    let name = str_field(scenario, "name")?;
    let options = scenario.get("options").ok_or("scenario options")?;
    let steps = scenario
        .get("steps")
        .and_then(Value::as_array)
        .ok_or("scenario steps")?;
    let replay = Replay {
        host: FakeHost::from_options(options),
        unloader: SessionUnloader::new(UnloadTiming::new(IDLE_MS, SWEEP_INTERVAL_MS)?),
        clock: Cell::new(0),
        tokens: RefCell::new(BTreeMap::new()),
        refs: RefCell::new(BTreeMap::new()),
    };
    for (index, expected) in steps.iter().enumerate() {
        let step = replay.run_step(expected)?;
        if &step != expected {
            return Err(format!("{name} step {index}: expected {expected}; got {step}").into());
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
