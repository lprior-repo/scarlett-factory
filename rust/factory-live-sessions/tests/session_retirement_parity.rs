//! Replays `parity/session_retirement.json`, captured from `@mastra/factory`
//! `SessionRetirementCoordinator` (node 20, `/tmp/retire-capture/capture.mjs`) with fake
//! sandboxes, a fake source-control store and a fake work-item store.
//!
//! The fake host records every host call in the fixture's event format. The fake sandbox
//! reproduces the capture's handle semantics: a pending instance's `_destroy` returns without
//! logging, a failed `_destroy` leaves the status at `destroying`, and the memo is the handle
//! itself, so `mark_destroyed` sets its status. A scenario matches when its result, memo
//! presence, handle statuses, rows and events all equal the capture. Fan-out scenarios
//! compare the events as a multiset, since the JS fans out under `Promise.all`.
//!
//! A scenario's `clearRefsFailures` make that session's clear-references call stall for
//! `delayMs` polls and then fail, so the replay covers a slow failure racing a fast one.
//!
//! The failed-setup memo is not in the fixture's observable state, so the fake drops it.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::error::Error;
use std::future::Future;
use std::path::PathBuf;
use std::pin::{Pin, pin};
use std::rc::Rc;
use std::task::{Context, Poll, Waker};

use factory_live_sessions::session_retirement::{
    EnvTeardown, Fault, HeldEntry, HeldSandbox, Retirement, RetirementHost, Row, Settle,
};
use serde_json::{Map, Value, json};

type Memo = BTreeMap<String, HeldEntry<FakeSandbox>>;
type Handles = Vec<(String, Rc<RefCell<String>>)>;
type MapsTuple = (
    BTreeMap<String, Vec<EnvTeardown>>,
    BTreeMap<String, Option<String>>,
    BTreeMap<String, Option<Vec<String>>>,
);

type TestResult = Result<(), Box<dyn Error>>;
type Log = Rc<RefCell<Vec<Value>>>;

const DESTROY_TIMEOUT_MS: u64 = 40;
const REQUIRE_EXEC: &str = "Sandbox provider 'fake' does not support executeCommand, which is required to run git and filesystem operations in a session.";

#[derive(Clone, Copy)]
enum Behave {
    Ok,
    Hang,
    Gone410,
    Gone404,
    Route404,
    Boom,
}

fn load() -> Result<Value, Box<dyn Error>> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("parity")
        .join("session_retirement.json");
    Ok(serde_json::from_str(&std::fs::read_to_string(path)?)?)
}

fn text<'a>(value: &'a Value, key: &str) -> Result<&'a str, Box<dyn Error>> {
    value
        .get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| format!("missing string field {key}").into())
}

fn opt_text<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key).and_then(Value::as_str)
}

fn flag(value: &Value, key: &str) -> bool {
    value.get(key).and_then(Value::as_bool).unwrap_or(false)
}

fn array<'a>(value: &'a Value, key: &str) -> Result<&'a Vec<Value>, Box<dyn Error>> {
    value
        .get(key)
        .and_then(Value::as_array)
        .ok_or_else(|| format!("missing array field {key}").into())
}

fn behave_named(name: &str) -> Result<Behave, Box<dyn Error>> {
    Ok(match name {
        "ok" => Behave::Ok,
        "hang" => Behave::Hang,
        "gone410" => Behave::Gone410,
        "gone404" => Behave::Gone404,
        "route404" => Behave::Route404,
        "boom" => Behave::Boom,
        other => return Err(format!("unknown behaviour {other}").into()),
    })
}

fn plain(message: &str) -> Fault {
    Fault {
        status: None,
        code: None,
        message: message.to_owned(),
    }
}

/// The provider error a behaviour raises, as the capture's `providerError` builds it.
fn settle_fault(behave: Behave) -> Result<(), Fault> {
    let (status, code, message) = match behave {
        Behave::Ok => return Ok(()),
        Behave::Hang => return Err(plain("unexpected hang outside destroy")),
        Behave::Gone410 => (Some(410), None, "gone"),
        Behave::Gone404 => (Some(404), None, "missing"),
        Behave::Route404 => (Some(404), Some("route_missing"), "route"),
        Behave::Boom => (None, None, "boom"),
    };
    Err(Fault {
        status,
        code: code.map(str::to_owned),
        message: message.to_owned(),
    })
}

/// Pends for `remaining` polls, standing in for a slow store call.
struct Yield {
    remaining: u64,
}

impl Future for Yield {
    type Output = ();

    fn poll(mut self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<()> {
        if self.remaining == 0 {
            return Poll::Ready(());
        }
        self.remaining -= 1;
        Poll::Pending
    }
}

/// Drives a retirement future to completion on the calling thread. The fake host's futures
/// resolve without external wakeups, so a polling loop is enough.
fn block_on<F: Future>(future: F) -> F::Output {
    let mut future = pin!(future);
    let mut cx = Context::from_waker(Waker::noop());
    loop {
        if let Poll::Ready(output) = future.as_mut().poll(&mut cx) {
            return output;
        }
    }
}

/// A held sandbox. Its status lives in a shared cell so the replay reads it after eviction,
/// as the capture reads the handle it kept.
struct FakeSandbox {
    name: String,
    status: Rc<RefCell<String>>,
    log: Log,
    exec: Option<String>,
    stop: Behave,
    destroy: Behave,
    reset_behavior: Behave,
    has_reset: bool,
    null_on_reset: bool,
    nulled: Rc<Cell<bool>>,
}

impl FakeSandbox {
    fn status(&self) -> String {
        self.status.borrow().clone()
    }

    fn set_status(&self, status: &str) {
        *self.status.borrow_mut() = status.to_owned();
    }

    fn emit(&self, method: &str) {
        self.log
            .borrow_mut()
            .push(json!({ "e": "sandbox", "name": self.name, "m": method }));
    }

    fn lifecycle_destroy(&self, behave: Behave) -> Result<Settle, Fault> {
        if self.status() == "pending" {
            return Ok(Settle::Done);
        }
        self.emit("_destroy");
        self.set_status("destroying");
        if matches!(behave, Behave::Hang) {
            return Ok(Settle::TimedOut);
        }
        settle_fault(behave)?;
        self.set_status("destroyed");
        Ok(Settle::Done)
    }
}

impl HeldSandbox for FakeSandbox {
    fn is_pending(&self) -> bool {
        self.status() == "pending"
    }

    async fn run_teardown(&mut self, dir: &str, command: &str) -> Result<(), Fault> {
        let mode = self.exec.as_deref().ok_or_else(|| plain(REQUIRE_EXEC))?;
        let exit_code = if mode == "fail" { 2 } else { 0 };
        self.log.borrow_mut().push(json!({
            "e": "teardown",
            "name": self.name,
            "dir": dir,
            "command": command,
            "exitCode": exit_code,
        }));
        if exit_code == 0 {
            return Ok(());
        }
        Err(plain("Teardown command failed (exit 2): teardown exploded"))
    }

    async fn release_stop(&mut self) -> Result<(), Fault> {
        self.emit("_stop");
        self.set_status("stopped");
        settle_fault(self.stop)
    }

    async fn release_destroy(&mut self) -> Result<(), Fault> {
        match self.lifecycle_destroy(self.destroy)? {
            Settle::Done => Ok(()),
            Settle::TimedOut => Err(plain("unexpected hang on release")),
        }
    }

    async fn destroy_plain(&mut self) -> Result<(), Fault> {
        self.emit("destroy");
        settle_fault(self.destroy)?;
        self.set_status("destroyed");
        Ok(())
    }

    fn has_lifecycle_destroy(&self) -> bool {
        true
    }

    async fn destroy_lifecycle(&mut self, _timeout_ms: u64) -> Result<Settle, Fault> {
        self.lifecycle_destroy(self.destroy)
    }

    fn has_reset(&self) -> bool {
        self.has_reset
    }

    async fn reset(&mut self, timeout_ms: u64) -> Result<(), Fault> {
        self.emit(&format!("_reset timeoutMs={timeout_ms}"));
        let outcome = settle_fault(self.reset_behavior);
        if outcome.is_ok() {
            self.set_status("stopped");
            if self.null_on_reset {
                self.nulled.set(true);
            }
        }
        outcome
    }

    fn mark_destroyed(&mut self) {
        self.set_status("destroyed");
    }
}

struct Identity {
    stop: Behave,
    destroy: Behave,
}

/// A slow-then-failing clear-references call for one session.
struct RefsFailure {
    delay: u64,
    message: String,
}

/// The fake source-control, work-item and provider stores, plus the held memo.
struct FakeHost {
    log: Log,
    rows: RefCell<Vec<Row>>,
    env: BTreeMap<String, Vec<EnvTeardown>>,
    project_commands: BTreeMap<String, Option<String>>,
    project_lookup_throws: bool,
    work_items: BTreeMap<String, Option<Vec<String>>>,
    invalidate_throws: bool,
    unload_throws: bool,
    clear_refs_throws: bool,
    clear_refs_failures: BTreeMap<String, RefsFailure>,
    identity: Option<Identity>,
    held: RefCell<BTreeMap<String, HeldEntry<FakeSandbox>>>,
    reattach_on_persist: bool,
    /// Set by a reset whose sandbox nulls the stored workdir, as the capture does.
    nulled: Rc<Cell<bool>>,
}

impl FakeHost {
    fn record(&self, event: Value) {
        self.log.borrow_mut().push(event);
    }

    fn identity_call(&self, row: &Row, method: &str) -> Result<(), Fault> {
        let identity = self.identity.as_ref().ok_or_else(|| plain("no provider"))?;
        let behave = if method == "stop" {
            identity.stop
        } else {
            identity.destroy
        };
        self.record(json!({
            "e": "create",
            "sessionId": row.id,
            "sandboxId": row.sandbox_id,
        }));
        self.record(json!({ "e": "identity", "m": method }));
        settle_fault(behave)
    }
}

impl RetirementHost for FakeHost {
    type Held = FakeSandbox;

    async fn session_by_id(&self, session_id: &str) -> Result<Option<Row>, String> {
        self.record(json!({ "e": "get", "sessionId": session_id }));
        Ok(self
            .rows
            .borrow()
            .iter()
            .find(|row| row.session_id == session_id)
            .cloned()
            .map(|mut row| {
                if self.nulled.get() {
                    row.sandbox_workdir = None;
                }
                row
            }))
    }

    async fn sessions_by_project(&self, project_repository_id: &str) -> Result<Vec<Row>, String> {
        self.record(json!({
            "e": "listByProjectRepository",
            "projectRepositoryId": project_repository_id,
        }));
        Ok(self
            .rows
            .borrow()
            .iter()
            .filter(|row| row.project_repository_id.as_deref() == Some(project_repository_id))
            .cloned()
            .collect())
    }

    async fn project_teardown(
        &self,
        org_id: &str,
        project_repository_id: &str,
    ) -> Result<Option<String>, String> {
        self.record(json!({ "e": "projectRepoGet", "orgId": org_id, "id": project_repository_id }));
        if self.project_lookup_throws {
            return Err("db down".to_owned());
        }
        Ok(self
            .project_commands
            .get(project_repository_id)
            .cloned()
            .flatten())
    }

    async fn work_item_session_ids(
        &self,
        org_id: &str,
        work_item_id: &str,
    ) -> Result<Option<Vec<String>>, String> {
        self.record(json!({ "e": "workItemGet", "orgId": org_id, "id": work_item_id }));
        Ok(self.work_items.get(work_item_id).cloned().flatten())
    }

    async fn clear_session_references(&self, org_id: &str, session_id: &str) -> Result<(), String> {
        self.record(json!({ "e": "clearRefs", "orgId": org_id, "sessionId": session_id }));
        if let Some(failure) = self.clear_refs_failures.get(session_id) {
            Yield {
                remaining: failure.delay,
            }
            .await;
            return Err(failure.message.clone());
        }
        if self.clear_refs_throws {
            return Err("refs locked".to_owned());
        }
        Ok(())
    }

    async fn delete_session(&self, row_id: &str) -> Result<(), String> {
        self.record(json!({ "e": "deleteSession", "id": row_id }));
        self.rows.borrow_mut().retain(|row| row.id != row_id);
        Ok(())
    }

    async fn set_sandbox(
        &self,
        row_id: &str,
        sandbox_id: Option<&str>,
        workdir: &str,
    ) -> Result<(), String> {
        self.record(json!({
            "e": "setSandbox",
            "id": row_id,
            "sandboxId": sandbox_id,
            "sandboxWorkdir": workdir,
        }));
        if let Some(row) = self
            .rows
            .borrow_mut()
            .iter_mut()
            .find(|row| row.id == row_id)
        {
            row.sandbox_id = sandbox_id.map(str::to_owned);
            row.sandbox_workdir = Some(workdir.to_owned());
            self.nulled.set(false);
        }
        if self.reattach_on_persist {
            self.held
                .borrow_mut()
                .insert(row_id.to_owned(), fresh_entry(&self.log, &self.nulled));
        }
        Ok(())
    }

    async fn invalidate(&self, session_id: &str) -> Result<(), String> {
        self.record(json!({ "e": "invalidate", "sessionId": session_id }));
        if self.invalidate_throws {
            return Err("cache down".to_owned());
        }
        Ok(())
    }

    async fn unload(&self, session_id: &str) -> Result<(), String> {
        self.record(json!({ "e": "unload", "sessionId": session_id }));
        if self.unload_throws {
            return Err("unload down".to_owned());
        }
        Ok(())
    }

    fn env_teardowns(&self, session_id: &str) -> Vec<EnvTeardown> {
        self.env.get(session_id).cloned().unwrap_or_default()
    }

    /// The failed-setup memo is not observable in the fixture, so the fake keeps none.
    fn clear_failed_setup(&self, _row_id: &str) {}

    fn take_held(&self, row_id: &str) -> Option<HeldEntry<FakeSandbox>> {
        self.held.borrow_mut().remove(row_id)
    }

    fn put_held(&self, row_id: &str, entry: HeldEntry<FakeSandbox>) {
        self.held.borrow_mut().insert(row_id.to_owned(), entry);
    }

    fn evict_held(&self, row_id: &str) {
        self.held.borrow_mut().remove(row_id);
    }

    fn has_provider(&self) -> bool {
        self.identity.is_some()
    }

    async fn identity_stop(&self, row: &Row) -> Result<(), Fault> {
        self.identity_call(row, "stop")
    }

    async fn identity_destroy(&self, row: &Row) -> Result<(), Fault> {
        self.identity_call(row, "destroy")
    }

    fn warn(&self, message: &str, details: Value) {
        self.record(json!({ "e": "warn", "message": message, "details": details }));
    }

    fn count(&self, name: &str, labels: Option<Value>) {
        self.record(json!({ "e": "metric", "name": name, "labels": labels }));
    }
}

fn row_from(value: &Value) -> Result<Row, Box<dyn Error>> {
    Ok(Row {
        id: text(value, "id")?.to_owned(),
        session_id: text(value, "sessionId")?.to_owned(),
        org_id: text(value, "orgId")?.to_owned(),
        project_repository_id: opt_text(value, "projectRepositoryId").map(str::to_owned),
        sandbox_id: opt_text(value, "sandboxId").map(str::to_owned),
        sandbox_workdir: opt_text(value, "sandboxWorkdir").map(str::to_owned),
    })
}

fn row_json(row: &Row) -> Value {
    json!({
        "id": row.id,
        "sessionId": row.session_id,
        "orgId": row.org_id,
        "projectRepositoryId": row.project_repository_id,
        "sandboxId": row.sandbox_id,
        "sandboxWorkdir": row.sandbox_workdir,
    })
}

fn build_memo(
    setup: &Value,
    log: &Log,
    nulled: &Rc<Cell<bool>>,
) -> Result<(Memo, Handles), Box<dyn Error>> {
    let mut held = BTreeMap::new();
    let mut handles = Vec::new();
    for memo in array(setup, "memo")? {
        let spec = memo.get("sandbox").ok_or("memo entry without sandbox")?;
        let name = text(spec, "name")?.to_owned();
        let status = Rc::new(RefCell::new(
            opt_text(spec, "status").unwrap_or("running").to_owned(),
        ));
        handles.push((name.clone(), Rc::clone(&status)));
        let sandbox = FakeSandbox {
            name,
            status,
            log: Rc::clone(log),
            exec: opt_text(spec, "exec").map(str::to_owned),
            stop: behave_named(opt_text(spec, "stop").unwrap_or("ok"))?,
            destroy: behave_named(opt_text(spec, "destroy").unwrap_or("ok"))?,
            reset_behavior: behave_named(opt_text(spec, "resetBehavior").unwrap_or("ok"))?,
            has_reset: spec.get("reset").and_then(Value::as_bool).unwrap_or(true),
            null_on_reset: flag(memo, "nullWorkdirOnReset"),
            nulled: Rc::clone(nulled),
        };
        let workdir = opt_text(memo, "workdir").map(str::to_owned);
        held.insert(text(memo, "id")?.to_owned(), HeldEntry { sandbox, workdir });
    }
    Ok((held, handles))
}

/// A fresh memo entry, left behind when the persist step re-attaches a sandbox.
fn fresh_entry(log: &Log, nulled: &Rc<Cell<bool>>) -> HeldEntry<FakeSandbox> {
    let sandbox = FakeSandbox {
        name: "fresh".to_owned(),
        status: Rc::new(RefCell::new("running".to_owned())),
        log: Rc::clone(log),
        exec: None,
        stop: Behave::Ok,
        destroy: Behave::Ok,
        reset_behavior: Behave::Ok,
        has_reset: true,
        null_on_reset: false,
        nulled: Rc::clone(nulled),
    };
    HeldEntry {
        sandbox,
        workdir: None,
    }
}

fn build_maps(setup: &Value) -> Result<MapsTuple, Box<dyn Error>> {
    let mut env = BTreeMap::new();
    for (session_id, teardowns) in object(setup, "env")? {
        let mut list = Vec::new();
        for teardown in teardowns
            .as_array()
            .ok_or("env teardowns must be an array")?
        {
            list.push(EnvTeardown {
                slug: text(teardown, "slug")?.to_owned(),
                dir: text(teardown, "dir")?.to_owned(),
                command: text(teardown, "command")?.to_owned(),
            });
        }
        env.insert(session_id.clone(), list);
    }
    let mut commands = BTreeMap::new();
    for (repo_id, repo) in object(setup, "projectRepos")? {
        commands.insert(
            repo_id.clone(),
            opt_text(repo, "teardownCommand").map(str::to_owned),
        );
    }
    let mut work_items = BTreeMap::new();
    for (item_id, item) in object(setup, "workItems")? {
        let mut ids = Vec::new();
        for session in object(item, "sessions")?.values() {
            ids.push(text(session, "sessionId")?.to_owned());
        }
        work_items.insert(item_id.clone(), Some(ids));
    }
    Ok((env, commands, work_items))
}

fn build_refs_failures(setup: &Value) -> Result<BTreeMap<String, RefsFailure>, Box<dyn Error>> {
    let mut failures = BTreeMap::new();
    for (session_id, failure) in object(setup, "clearRefsFailures")? {
        let delay = failure
            .get("delayMs")
            .and_then(Value::as_u64)
            .ok_or("delayMs must be a number")?;
        failures.insert(
            session_id.clone(),
            RefsFailure {
                delay,
                message: text(failure, "message")?.to_owned(),
            },
        );
    }
    Ok(failures)
}

fn object<'a>(value: &'a Value, key: &str) -> Result<&'a Map<String, Value>, Box<dyn Error>> {
    value
        .get(key)
        .and_then(Value::as_object)
        .ok_or_else(|| format!("missing object field {key}").into())
}

fn build(s: &Value) -> Result<(FakeHost, Handles), Box<dyn Error>> {
    let setup = s.get("setup").ok_or("missing setup")?;
    let log: Log = Rc::new(RefCell::new(Vec::new()));
    let nulled = Rc::new(Cell::new(false));
    let (held, handles) = build_memo(setup, &log, &nulled)?;
    let (env, project_commands, work_items) = build_maps(setup)?;
    let identity = match setup.get("provider") {
        None | Some(Value::Null) => None,
        Some(provider) => Some(Identity {
            stop: behave_named(opt_text(provider, "stop").unwrap_or("ok"))?,
            destroy: behave_named(opt_text(provider, "destroy").unwrap_or("ok"))?,
        }),
    };
    let rows = array(s, "rows")?
        .iter()
        .map(row_from)
        .collect::<Result<Vec<_>, _>>()?;
    let host = FakeHost {
        log,
        rows: RefCell::new(rows),
        env,
        project_commands,
        project_lookup_throws: flag(setup, "projectReposThrow"),
        work_items,
        invalidate_throws: flag(setup, "invalidateThrows"),
        unload_throws: flag(setup, "unloadThrows"),
        clear_refs_throws: flag(setup, "clearRefsThrow"),
        clear_refs_failures: build_refs_failures(setup)?,
        identity,
        held: RefCell::new(held),
        reattach_on_persist: flag(setup, "reattachOnPersist"),
        nulled,
    };
    Ok((host, handles))
}

/// Runs the scenario's operation. A coordinator error is returned as `{"error": message}`,
/// as the capture records it.
fn dispatch(host: &FakeHost, s: &Value) -> Result<Value, Box<dyn Error>> {
    let input = s.get("input").ok_or("missing input")?;
    let org = text(input, "orgId")?;
    let retirement = Retirement::new(DESTROY_TIMEOUT_MS);
    let outcome: Result<Value, String> = match text(s, "op")? {
        "retire" => block_on(retirement.retire_session(
            host,
            org,
            text(input, "sessionId")?,
            flag(input, "deleteSession"),
            flag(input, "withWorkItems"),
        ))
        .map(|()| Value::Null),
        "stop" => block_on(retirement.stop_session_sandbox(host, org, text(input, "sessionId")?))
            .map(|()| Value::Null),
        "recreate" => {
            block_on(retirement.recreate_session_sandbox(host, org, text(input, "sessionId")?))
                .map(|outcome| json!(outcome))
        }
        "reset" => block_on(retirement.reset_session_sandbox(host, org, text(input, "sessionId")?))
            .map(|outcome| json!(outcome)),
        "workItems" => {
            block_on(retirement.retire_work_item_sessions(host, org, text(s, "workItemId")?))
                .map(|()| Value::Null)
        }
        "project" => block_on(retirement.retire_project_repository_sessions(
            host,
            org,
            text(s, "projectRepositoryId")?,
            flag(input, "withWorkItems"),
        ))
        .map(|()| Value::Null),
        other => return Err(format!("unknown op {other}").into()),
    };
    Ok(outcome.unwrap_or_else(|error| json!({ "error": error })))
}

fn observe(s: &Value) -> Result<Value, Box<dyn Error>> {
    let (host, handles) = build(s)?;
    let outcome = dispatch(&host, s)?;
    let setup = s.get("setup").ok_or("missing setup")?;
    let held = host.held.borrow();
    let mut memo_after = Map::new();
    for memo in array(setup, "memo")? {
        let id = text(memo, "id")?;
        memo_after.insert(id.to_owned(), json!(held.contains_key(id)));
    }
    let status_after: Map<String, Value> = handles
        .iter()
        .map(|(name, status)| (name.clone(), json!(status.borrow().clone())))
        .collect();
    let rows_after: Vec<Value> = host.rows.borrow().iter().map(row_json).collect();
    let events = host.log.borrow().clone();
    Ok(json!({
        "result": outcome,
        "memoAfter": memo_after,
        "statusAfter": status_after,
        "rowsAfter": rows_after,
        "events": events,
    }))
}

/// Whether `actual` holds the same values as `expected` with the same multiplicities.
fn same_multiset(actual: &[Value], expected: &[Value]) -> bool {
    if actual.len() != expected.len() {
        return false;
    }
    let mut remaining: Vec<&Value> = actual.iter().collect();
    for want in expected {
        match remaining.iter().position(|got| *got == want) {
            Some(index) => {
                remaining.swap_remove(index);
            }
            None => return false,
        }
    }
    true
}

/// Compares one scenario with its capture. Returns a description of each mismatched field.
fn check(s: &Value) -> Result<Vec<String>, Box<dyn Error>> {
    let observed = observe(s)?;
    let mut mismatches = Vec::new();
    for key in ["result", "memoAfter", "statusAfter", "rowsAfter"] {
        if observed.get(key) != s.get(key) {
            mismatches.push(format!("{key}: observed {observed:?}"));
        }
    }
    let actual = array(&observed, "events")?;
    if s.get("fanout") == Some(&Value::Bool(true)) {
        let expected: Vec<Value> = array(s, "eventsSorted")?
            .iter()
            .map(|event| {
                let line = event.as_str().ok_or("eventsSorted entries are strings")?;
                Ok::<Value, Box<dyn Error>>(serde_json::from_str(line)?)
            })
            .collect::<Result<_, _>>()?;
        if !same_multiset(actual, &expected) {
            mismatches.push("events (multiset)".to_owned());
        }
    } else if Some(actual) != s.get("events").and_then(Value::as_array) {
        mismatches.push("events".to_owned());
    }
    Ok(mismatches)
}

#[test]
fn replays_session_retirement_fixture() -> TestResult {
    let fixture = load()?;
    let mut failures = Vec::new();
    for s in array(&fixture, "scenarios")? {
        let name = text(s, "name")?;
        for mismatch in check(s)? {
            failures.push(format!("{name}: {mismatch}"));
        }
    }
    if failures.is_empty() {
        return Ok(());
    }
    Err(failures.join("\n").into())
}
