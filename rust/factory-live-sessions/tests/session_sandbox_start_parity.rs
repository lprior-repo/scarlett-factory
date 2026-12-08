//! Replays `parity/session_sandbox_start.json`, captured from the `POST
//! /web/user-sessions/:sessionId/sandbox/start` route in `routes/source-control-sessions.js`
//! (node 20, `/tmp/start-capture/capture.mjs`) with fake controller sessions, a fake workspace
//! sandbox, and a `console.warn` spy.
//!
//! The fake host logs each host call in the fixture's format: `getSession`, `queryThreadById`,
//! `createSession`, `state.get`, `state.set`, `sandbox.start`. A scenario matches when its
//! response status and body, its warnings and its call order all equal the capture.

use std::cell::RefCell;
use std::error::Error;
use std::path::PathBuf;
use std::rc::Rc;

use factory_live_sessions::org_seed::{OrgState, OrgUpdates, SessionOrgStore};
use factory_live_sessions::session_conversation::{
    ConversationController, ConversationLive, ThreadMetadataStore,
};
use factory_live_sessions::session_sandbox_start::{
    HostError, StartController, StartLive, StartSession, start_sandbox,
};
use serde_json::{Map, Value, json};

type TestResult = Result<(), Box<dyn Error>>;
type Log = Rc<RefCell<Vec<String>>>;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum Workspace {
    #[default]
    Sandbox,
    Absent,
    NoStart,
}

/// The workspace, start failure, and state-write failure of one live session.
#[derive(Debug, Clone, Default)]
struct FakeSetup {
    workspace: Workspace,
    start_error: Option<String>,
    set_fails_on: Option<String>,
}

struct FakeController {
    exists: bool,
    get_error: Option<String>,
    create_error: Option<String>,
    live: FakeSetup,
    log: Log,
    warnings: Log,
    errors: Log,
    threads: FakeThreads,
}

/// Thread metadata that records the bind's writes apart from the call log.
#[derive(Default)]
struct FakeThreads {
    metadata: RefCell<Map<String, Value>>,
    writes: RefCell<Vec<(String, Value)>>,
}

impl ThreadMetadataStore for FakeThreads {
    fn metadata(&self, _thread_id: &str) -> Result<Map<String, Value>, HostError> {
        Ok(self.metadata.borrow().clone())
    }

    fn set_metadata(&self, _thread_id: &str, key: &str, value: Value) -> Result<(), HostError> {
        self.metadata
            .borrow_mut()
            .insert(key.to_owned(), value.clone());
        self.writes.borrow_mut().push((key.to_owned(), value));
        Ok(())
    }
}

struct FakeLive {
    log: Log,
    state: Rc<RefCell<Map<String, Value>>>,
    setup: FakeSetup,
}

struct Observed {
    status: u16,
    body: Value,
    warnings: Vec<String>,
    errors: Vec<String>,
    calls: Vec<String>,
}

fn load() -> Result<Value, Box<dyn Error>> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("parity")
        .join("session_sandbox_start.json");
    Ok(serde_json::from_str(&std::fs::read_to_string(path)?)?)
}

fn text<'a>(value: &'a Value, key: &str) -> Result<&'a str, Box<dyn Error>> {
    value
        .get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| format!("missing string field {key}").into())
}

fn opt(value: &Value, key: &str) -> Option<String> {
    value.get(key).and_then(Value::as_str).map(str::to_owned)
}

fn parse_workspace(value: &Value) -> Result<Workspace, Box<dyn Error>> {
    match text(value, "workspace")? {
        "sandbox" => Ok(Workspace::Sandbox),
        "none" => Ok(Workspace::Absent),
        "no-start" => Ok(Workspace::NoStart),
        other => Err(format!("unknown workspace {other}").into()),
    }
}

fn parse_live(value: &Value) -> Result<FakeSetup, Box<dyn Error>> {
    Ok(FakeSetup {
        workspace: parse_workspace(value)?,
        start_error: value
            .get("startError")
            .and_then(|error| error.get("message"))
            .and_then(Value::as_str)
            .map(str::to_owned),
        set_fails_on: opt(value, "setFailsOn"),
    })
}

fn controller_for(
    setup: &Value,
    log: Log,
    warnings: Log,
    errors: Log,
) -> Result<FakeController, Box<dyn Error>> {
    let exists = setup
        .get("exists")
        .and_then(Value::as_bool)
        .ok_or("missing exists")?;
    let live = match setup.get("created") {
        Some(created) => parse_live(created)?,
        None if setup.get("workspace").is_some() => parse_live(setup)?,
        None => FakeSetup::default(),
    };
    Ok(FakeController {
        exists,
        get_error: opt(setup, "getError"),
        create_error: opt(setup, "createError"),
        live,
        log,
        warnings,
        errors,
        threads: FakeThreads::default(),
    })
}

fn start_session(value: &Value) -> Result<StartSession, Box<dyn Error>> {
    Ok(StartSession {
        session_id: text(value, "sessionId")?.to_owned(),
        org_id: text(value, "orgId")?.to_owned(),
        user_id: text(value, "userId")?.to_owned(),
        factory_project_id: opt(value, "factoryProjectId"),
        project_repository_id: opt(value, "projectRepositoryId"),
        sandbox_available: true,
    })
}

fn run(scenario: &Value) -> Result<Observed, Box<dyn Error>> {
    let log: Log = Rc::new(RefCell::new(Vec::new()));
    let warnings: Log = Rc::new(RefCell::new(Vec::new()));
    let errors: Log = Rc::new(RefCell::new(Vec::new()));
    let controller = controller_for(
        &scenario["setup"],
        log.clone(),
        warnings.clone(),
        errors.clone(),
    )?;
    let session = start_session(&scenario["session"])?;
    let (status, body) = start_sandbox(&controller, &session).response();
    let warnings = warnings.borrow().clone();
    let errors = errors.borrow().clone();
    let calls = log.borrow().clone();
    Ok(Observed {
        status,
        body,
        warnings,
        errors,
        calls,
    })
}

fn expected_strings(value: &Value, key: &str) -> Result<Vec<String>, Box<dyn Error>> {
    let array = value
        .get(key)
        .and_then(Value::as_array)
        .ok_or_else(|| format!("missing array {key}"))?;
    array
        .iter()
        .map(|item| Ok(item.as_str().ok_or("non-string entry")?.to_owned()))
        .collect()
}

fn expected_errors(scenario: &Value) -> Result<Vec<String>, Box<dyn Error>> {
    let array = scenario
        .get("errors")
        .and_then(Value::as_array)
        .ok_or("missing array errors")?;
    array
        .iter()
        .map(|item| -> Result<String, Box<dyn Error>> {
            Ok(format!(
                "{}|{}|{}",
                text(item, "message")?,
                text(item, "sessionId")?,
                text(item, "error")?
            ))
        })
        .collect()
}

fn mismatches(
    name: &str,
    scenario: &Value,
    observed: &Observed,
) -> Result<Vec<String>, Box<dyn Error>> {
    let mut failures = Vec::new();
    let status = scenario["response"]["status"].as_u64();
    if status != Some(u64::from(observed.status)) {
        failures.push(format!("{name}: status {status:?} != {}", observed.status));
    }
    if scenario["response"]["body"] != observed.body {
        failures.push(format!(
            "{name}: body {} != {}",
            scenario["response"]["body"], observed.body
        ));
    }
    let warnings = expected_strings(scenario, "warnings")?;
    if warnings != observed.warnings {
        failures.push(format!(
            "{name}: warnings {warnings:?} != {:?}",
            observed.warnings
        ));
    }
    let errors = expected_errors(scenario)?;
    if errors != observed.errors {
        failures.push(format!(
            "{name}: errors {errors:?} != {:?}",
            observed.errors
        ));
    }
    let calls = expected_strings(scenario, "calls")?;
    if calls != observed.calls {
        failures.push(format!("{name}: calls {calls:?} != {:?}", observed.calls));
    }
    Ok(failures)
}

#[test]
fn sandbox_start_replays_capture() -> TestResult {
    let fixture = load()?;
    let scenarios = fixture["scenarios"].as_array().ok_or("missing scenarios")?;
    let mut failures = Vec::new();
    for scenario in scenarios {
        let name = text(scenario, "name")?;
        failures.extend(mismatches(name, scenario, &run(scenario)?)?);
    }
    if scenarios.len() < 13 {
        return Err(format!("expected 13 scenarios, found {}", scenarios.len()).into());
    }
    if failures.is_empty() {
        Ok(())
    } else {
        Err(failures.join("\n").into())
    }
}

impl ConversationController for FakeController {
    type Live = FakeLive;
    type Threads = FakeThreads;

    fn create_session(
        &self,
        session: &StartSession,
        resource_id: &str,
    ) -> Result<FakeLive, HostError> {
        let call = json!({
            "id": session.session_id,
            "resourceId": resource_id,
            "threadId": session.session_id,
            "ownerId": session.user_id,
            "user": { "workosId": session.user_id, "organizationId": session.org_id },
        });
        self.log.borrow_mut().push(format!("createSession:{call}"));
        if let Some(message) = &self.create_error {
            return Err(HostError(message.clone()));
        }
        Ok(self.live())
    }

    fn warn(&self, message: &str, error: &str) {
        self.warnings
            .borrow_mut()
            .push(format!("{message}|{error}"));
    }

    fn threads(&self) -> &FakeThreads {
        &self.threads
    }
}

impl StartController for FakeController {
    fn get_session(&self, session_id: &str) -> Result<Option<FakeLive>, HostError> {
        self.log
            .borrow_mut()
            .push(format!("getSession:{session_id}"));
        if let Some(message) = &self.get_error {
            return Err(HostError(message.clone()));
        }
        Ok(self.exists.then(|| self.live()))
    }

    fn memory_resource_id(&self, session: &StartSession) -> Result<String, HostError> {
        self.log
            .borrow_mut()
            .push(format!("queryThreadById:{}", session.session_id));
        Ok(session.user_id.clone())
    }

    fn log_error(&self, message: &str, session_id: &str, error: &str) {
        self.errors
            .borrow_mut()
            .push(format!("{message}|{session_id}|{error}"));
    }
}

impl FakeController {
    fn live(&self) -> FakeLive {
        FakeLive {
            log: self.log.clone(),
            state: Rc::new(RefCell::new(Map::new())),
            setup: self.live.clone(),
        }
    }
}

impl FakeLive {
    fn apply(&self, updates: Map<String, Value>) -> Result<(), HostError> {
        self.log
            .borrow_mut()
            .push(format!("state.set:{}", Value::Object(updates.clone())));
        let fails = self
            .setup
            .set_fails_on
            .as_deref()
            .is_some_and(|key| updates.contains_key(key));
        if fails {
            return Err(HostError("state store down".to_owned()));
        }
        self.state.borrow_mut().extend(updates);
        Ok(())
    }
}

impl SessionOrgStore for FakeLive {
    type Error = HostError;

    fn read_org_state(&self) -> Result<OrgState, HostError> {
        self.log.borrow_mut().push("state.get".to_owned());
        let state = self.state.borrow();
        Ok(OrgState {
            factory_org_id: state
                .get("factoryOrgId")
                .and_then(Value::as_str)
                .map(str::to_owned),
            factory_org_unresolved: state.get("factoryOrgUnresolved").and_then(Value::as_bool),
        })
    }

    fn write_org_state(&mut self, updates: &OrgUpdates) -> Result<(), HostError> {
        let mut map = Map::new();
        if let Some(id) = &updates.factory_org_id {
            map.insert("factoryOrgId".to_owned(), Value::String(id.clone()));
        }
        if let Some(flag) = updates.factory_org_unresolved {
            map.insert("factoryOrgUnresolved".to_owned(), Value::Bool(flag));
        }
        self.apply(map)
    }
}

impl ConversationLive for FakeLive {
    fn set_state(&mut self, updates: Map<String, Value>) -> Result<(), HostError> {
        self.apply(updates)
    }
}

impl StartLive for FakeLive {
    fn has_sandbox_start(&self) -> bool {
        self.setup.workspace == Workspace::Sandbox
    }

    fn start_sandbox(&self) -> Result<(), HostError> {
        self.log.borrow_mut().push("sandbox.start".to_owned());
        match &self.setup.start_error {
            Some(message) => Err(HostError(message.clone())),
            None => Ok(()),
        }
    }
}
