//! Replays every case of `fixtures/session_resolve.jsonl`, captured from the
//! original `resolveSubscriptionSession` (see `rust/MAP.md`, "factory-integration-core
//! capture method"). The controller, session, thread and source-control are
//! recording fakes that log in the capture's shape; each case's call log, result
//! and warnings are compared. The JS `console.warn(message, error)` pair is
//! compared as the port's single line `"{message} Error: {error}"` (the Node stack
//! is not reproduced).

use std::cell::RefCell;
use std::error::Error;
use std::rc::Rc;

use factory_integration_core::Failure;
use factory_integration_core::session_resolve::{
    ControllerSession, NewSession, SessionController, SubscriptionBinding, ThreadRecord,
    resolve_subscription_session,
};
use factory_integration_core::subscription_session::{RequestUser, SessionLookup, SessionRow};
use mastra_memory::org_seed::SessionState;
use serde_json::{Map, Value, json};

const FIXTURE: &str = include_str!("fixtures/session_resolve.jsonl");

/// Ordered calls made against the fakes, shared by every fake in one case.
type Log = Rc<RefCell<Vec<Value>>>;

struct FakeState {
    data: Map<String, Value>,
    log: Log,
}

impl SessionState for FakeState {
    type Error = Failure;

    fn snapshot(&self) -> Map<String, Value> {
        self.data.clone()
    }

    fn set(&mut self, updates: Map<String, Value>) -> Result<(), Failure> {
        self.log
            .borrow_mut()
            .push(json!({ "op": "stateSet", "updates": Value::Object(updates.clone()) }));
        self.data.extend(updates);
        Ok(())
    }
}

struct FakeSession {
    log: Log,
    thread_id: String,
    switch_noop: bool,
    state: Option<FakeState>,
}

impl ControllerSession for FakeSession {
    type State = FakeState;

    fn thread_id(&self) -> String {
        self.thread_id.clone()
    }

    fn state(&mut self) -> Option<&mut FakeState> {
        self.state.as_mut()
    }

    fn switch_thread(&mut self, thread_id: &str, user: &RequestUser) -> Result<(), Failure> {
        self.log.borrow_mut().push(json!({
            "op": "threadSwitch",
            "threadId": thread_id,
            "emitEvent": false,
            "user": user.to_json(),
        }));
        if !self.switch_noop {
            self.thread_id = thread_id.to_owned();
        }
        Ok(())
    }
}

/// A live session from the case's `live` input: `org` and `unresolved` seed its
/// state, `stateless` drops the state object, and `switchNoop` leaves the thread
/// where it was when switched.
fn live_session(log: &Log, live: &Value) -> FakeSession {
    let mut data = Map::new();
    if let Some(org) = live.get("org") {
        data.insert("factoryOrgId".to_owned(), org.clone());
    }
    if live["unresolved"] == json!(true) {
        data.insert("factoryOrgUnresolved".to_owned(), json!(true));
    }
    FakeSession {
        log: Rc::clone(log),
        thread_id: live["threadId"].as_str().unwrap_or_default().to_owned(),
        switch_noop: live["switchNoop"] == json!(true),
        state: (live["stateless"] != json!(true)).then(|| FakeState {
            data,
            log: Rc::clone(log),
        }),
    }
}

struct FakeController {
    log: Log,
    thread: Option<ThreadRecord>,
    live: Value,
}

impl SessionController for FakeController {
    type Session = FakeSession;

    fn query_thread_by_id(&self, thread_id: &str) -> Result<Option<ThreadRecord>, Failure> {
        self.log
            .borrow_mut()
            .push(json!({ "op": "queryThreadById", "threadId": thread_id }));
        Ok(self.thread.clone())
    }

    fn get_session(&self, session_id: &str) -> Result<Option<FakeSession>, Failure> {
        self.log
            .borrow_mut()
            .push(json!({ "op": "getSession", "sessionId": session_id }));
        Ok((!self.live.is_null()).then(|| live_session(&self.log, &self.live)))
    }

    fn create_session(&self, session: NewSession<'_>) -> Result<FakeSession, Failure> {
        let mut tags = Map::new();
        tags.insert(
            "factoryProjectId".to_owned(),
            json!(session.factory_project_id),
        );
        if let Some(repository) = session.project_repository_id {
            tags.insert("projectRepositoryId".to_owned(), json!(repository));
        }
        self.log.borrow_mut().push(json!({
            "op": "createSession",
            "id": session.id,
            "ownerId": session.owner_id,
            "resourceId": session.resource_id,
            "tags": tags,
            "user": { "workosId": session.owner_id, "organizationId": session.organization_id },
        }));
        Ok(FakeSession {
            log: Rc::clone(&self.log),
            thread_id: "thread_default".to_owned(),
            switch_noop: false,
            state: Some(FakeState {
                data: Map::new(),
                log: Rc::clone(&self.log),
            }),
        })
    }
}

struct FakeLookup {
    log: Log,
    row: Value,
    throws: bool,
}

impl SessionLookup for FakeLookup {
    fn get_by_session_id(&self, session_id: &str) -> Result<Option<SessionRow>, Failure> {
        self.log
            .borrow_mut()
            .push(json!({ "op": "getBySessionId", "sessionId": session_id }));
        if self.throws {
            return Err(Failure("lookup failed".to_owned()));
        }
        Ok(session_row(&self.row))
    }
}

fn session_row(row: &Value) -> Option<SessionRow> {
    (!row.is_null()).then(|| SessionRow {
        user_id: row["userId"].as_str().map(str::to_owned),
        org_id: row["orgId"].as_str().map(str::to_owned),
        project_repository_id: row["projectRepositoryId"].as_str().map(str::to_owned),
    })
}

fn request_user(user: &Value) -> Option<RequestUser> {
    (!user.is_null()).then(|| RequestUser {
        workos_id: user["workosId"].as_str().map(str::to_owned),
        organization_id: user["organizationId"]
            .as_str()
            .unwrap_or_default()
            .to_owned(),
    })
}

fn thread_record(thread: &Value) -> Option<ThreadRecord> {
    (!thread.is_null()).then(|| ThreadRecord {
        resource_id: thread["resourceId"].as_str().map(str::to_owned),
    })
}

fn replay_case(case: &Value) -> Result<(), Box<dyn Error>> {
    let name = case["name"].as_str().ok_or("case without a name")?;
    let input = &case["input"];
    let binding = &input["binding"];
    let log: Log = Rc::default();

    let subscription = SubscriptionBinding {
        id: binding["id"].as_str().ok_or("binding without an id")?,
        session_id: binding["sessionId"].as_str(),
        resource_id: binding["resourceId"].as_str(),
        thread_id: binding["threadId"].as_str(),
    };
    let controller = FakeController {
        log: Rc::clone(&log),
        thread: thread_record(&input["thread"]),
        live: input["live"].clone(),
    };
    let lookup = match input["sourceControl"].as_str() {
        Some("absent") => None,
        Some(mode) => Some(FakeLookup {
            log: Rc::clone(&log),
            row: input["row"].clone(),
            throws: mode == "throws",
        }),
        None => return Err(format!("{name}: sourceControl missing").into()),
    };
    let lookup_ref: Option<&dyn SessionLookup> = lookup.as_ref().map(|l| l as &dyn SessionLookup);
    let run_context = || -> Result<Option<RequestUser>, Failure> {
        log.borrow_mut().push(json!({ "op": "runContext" }));
        Ok(request_user(&input["user"]))
    };

    let warnings = RefCell::new(Vec::<String>::new());
    let actual = match resolve_subscription_session(
        &controller,
        &subscription,
        "GitLab",
        lookup_ref,
        &run_context,
        &|message: &str| warnings.borrow_mut().push(message.to_owned()),
    ) {
        Ok(Some(session)) => json!({ "kind": "session", "threadId": session.thread_id() }),
        Ok(None) => json!({ "kind": "undefined" }),
        Err(error) => json!({ "kind": "throw", "message": error.0 }),
    };
    let actual_log = Value::Array(log.borrow().clone());
    let actual_warnings = json!(warnings.into_inner());
    check_field(name, "log", &actual_log, &case["log"])?;
    check_field(name, "result", &actual, &case["result"])?;
    check_field(
        name,
        "warnings",
        &actual_warnings,
        &expected_warnings(case)?,
    )?;
    Ok(())
}

fn check_field(
    name: &str,
    field: &str,
    actual: &Value,
    expected: &Value,
) -> Result<(), Box<dyn Error>> {
    if actual == expected {
        return Ok(());
    }
    Err(format!("{name}: {field}\n  actual:   {actual}\n  expected: {expected}").into())
}

/// The port's single warning line per captured `console.warn(message, error)`:
/// the error's message is appended after `Error: `, as the Node stack is not reproduced.
fn expected_warnings(case: &Value) -> Result<Value, Box<dyn Error>> {
    let warnings = case["warnings"].as_array().ok_or("case without warnings")?;
    Ok(Value::Array(
        warnings
            .iter()
            .map(|warning| {
                let message = warning["message"].as_str().unwrap_or_default();
                match warning["error"].as_str() {
                    Some(error) => json!(format!("{message} Error: {error}")),
                    None => json!(message),
                }
            })
            .collect(),
    ))
}

#[test]
fn resolve_matches_original_capture() -> Result<(), Box<dyn Error>> {
    for line in FIXTURE.lines() {
        replay_case(&serde_json::from_str(line)?)?;
    }
    Ok(())
}
