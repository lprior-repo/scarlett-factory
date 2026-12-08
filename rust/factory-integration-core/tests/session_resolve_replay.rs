//! Replays every case of `fixtures/session_resolve.jsonl`, captured from the
//! original `resolveSubscriptionSession` (see `rust/MAP.md`, "factory-integration-core
//! capture method"). The controller, session, thread and source-control are
//! recording fakes that log in the capture's shape; each case's call log, result
//! and warnings are compared. The JS `console.warn(message, error)` pair is
//! compared as the port's single line `"{message} Error: {error}"` (the Node stack
//! is not reproduced).

use std::error::Error;
use std::future::ready;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use factory_integration_core::session_resolve::{
    ControllerSession, NewSession, RunContext, SessionController, SubscriptionBinding,
    ThreadRecord, resolve_subscription_session,
};
use factory_integration_core::subscription_session::{RequestUser, SessionLookup, SessionRow};
use factory_integration_core::{BoxFuture, Failure};
use mastra_memory::org_seed::SessionState;
use serde_json::{Map, Value, json};

const FIXTURE: &str = include_str!("fixtures/session_resolve.jsonl");

/// Ordered calls made against the fakes, shared by every fake in one case.
type Log = Arc<Mutex<Vec<Value>>>;

fn lock<T>(value: &Mutex<T>) -> MutexGuard<'_, T> {
    value.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A fake call completes at once: its effects are recorded when it is made.
fn ready_result<'a, T: Send + 'a>(value: Result<T, Failure>) -> BoxFuture<'a, T> {
    Box::pin(ready(value))
}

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
        lock(&self.log)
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

    fn switch_thread<'a>(
        &'a mut self,
        thread_id: &'a str,
        user: &'a RequestUser,
    ) -> BoxFuture<'a, ()> {
        lock(&self.log).push(json!({
            "op": "threadSwitch",
            "threadId": thread_id,
            "emitEvent": false,
            "user": user.to_json(),
        }));
        if !self.switch_noop {
            self.thread_id = thread_id.to_owned();
        }
        ready_result(Ok(()))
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
        log: Arc::clone(log),
        thread_id: live["threadId"].as_str().unwrap_or_default().to_owned(),
        switch_noop: live["switchNoop"] == json!(true),
        state: (live["stateless"] != json!(true)).then(|| FakeState {
            data,
            log: Arc::clone(log),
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

    fn query_thread_by_id<'a>(
        &'a self,
        thread_id: &'a str,
    ) -> BoxFuture<'a, Option<ThreadRecord>> {
        lock(&self.log).push(json!({ "op": "queryThreadById", "threadId": thread_id }));
        ready_result(Ok(self.thread.clone()))
    }

    fn get_session<'a>(&'a self, session_id: &'a str) -> BoxFuture<'a, Option<FakeSession>> {
        lock(&self.log).push(json!({ "op": "getSession", "sessionId": session_id }));
        let live = (!self.live.is_null()).then(|| live_session(&self.log, &self.live));
        ready_result(Ok(live))
    }

    fn create_session<'a>(&'a self, session: NewSession<'a>) -> BoxFuture<'a, FakeSession> {
        let mut tags = Map::new();
        tags.insert(
            "factoryProjectId".to_owned(),
            json!(session.factory_project_id),
        );
        if let Some(repository) = session.project_repository_id {
            tags.insert("projectRepositoryId".to_owned(), json!(repository));
        }
        lock(&self.log).push(json!({
            "op": "createSession",
            "id": session.id,
            "ownerId": session.owner_id,
            "resourceId": session.resource_id,
            "tags": tags,
            "user": { "workosId": session.owner_id, "organizationId": session.organization_id },
        }));
        ready_result(Ok(FakeSession {
            log: Arc::clone(&self.log),
            thread_id: "thread_default".to_owned(),
            switch_noop: false,
            state: Some(FakeState {
                data: Map::new(),
                log: Arc::clone(&self.log),
            }),
        }))
    }
}

struct FakeLookup {
    log: Log,
    row: Value,
    throws: bool,
}

impl SessionLookup for FakeLookup {
    fn get_by_session_id<'a>(&'a self, session_id: &'a str) -> BoxFuture<'a, Option<SessionRow>> {
        lock(&self.log).push(json!({ "op": "getBySessionId", "sessionId": session_id }));
        if self.throws {
            return ready_result(Err(Failure("lookup failed".to_owned())));
        }
        ready_result(Ok(session_row(&self.row)))
    }
}

/// The case's `runContext`: logs the call, then yields the case's `user`.
struct FakeRunContext {
    log: Log,
    user: Value,
}

impl RunContext for FakeRunContext {
    fn request_user(&self) -> BoxFuture<'_, Option<RequestUser>> {
        lock(&self.log).push(json!({ "op": "runContext" }));
        ready_result(Ok(request_user(&self.user)))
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

async fn replay_case(case: &Value) -> Result<(), Box<dyn Error>> {
    let name = case["name"].as_str().ok_or("case without a name")?;
    let input = &case["input"];
    let binding = &input["binding"];
    let log: Log = Arc::default();

    let subscription = SubscriptionBinding {
        id: binding["id"].as_str().ok_or("binding without an id")?,
        session_id: binding["sessionId"].as_str(),
        resource_id: binding["resourceId"].as_str(),
        thread_id: binding["threadId"].as_str(),
    };
    let controller = FakeController {
        log: Arc::clone(&log),
        thread: thread_record(&input["thread"]),
        live: input["live"].clone(),
    };
    let lookup = match input["sourceControl"].as_str() {
        Some("absent") => None,
        Some(mode) => Some(FakeLookup {
            log: Arc::clone(&log),
            row: input["row"].clone(),
            throws: mode == "throws",
        }),
        None => return Err(format!("{name}: sourceControl missing").into()),
    };
    let lookup_ref: Option<&dyn SessionLookup> = lookup.as_ref().map(|l| l as &dyn SessionLookup);
    let run_context = FakeRunContext {
        log: Arc::clone(&log),
        user: input["user"].clone(),
    };

    let warnings = Mutex::new(Vec::<String>::new());
    let actual = match resolve_subscription_session(
        &controller,
        &subscription,
        "GitLab",
        lookup_ref,
        &run_context,
        &|message: &str| lock(&warnings).push(message.to_owned()),
    )
    .await
    {
        Ok(Some(session)) => json!({ "kind": "session", "threadId": session.thread_id() }),
        Ok(None) => json!({ "kind": "undefined" }),
        Err(error) => json!({ "kind": "throw", "message": error.0 }),
    };
    let actual_log = Value::Array(lock(&log).clone());
    let actual_warnings = json!(warnings.into_inner().unwrap_or_else(PoisonError::into_inner));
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

#[tokio::test]
async fn resolve_matches_original_capture() -> Result<(), Box<dyn Error>> {
    for line in FIXTURE.lines() {
        replay_case(&serde_json::from_str(line)?).await?;
    }
    Ok(())
}
