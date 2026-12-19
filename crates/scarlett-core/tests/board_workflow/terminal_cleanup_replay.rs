use std::collections::HashMap;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Waker};

use scarlett_core::board_workflow::terminal_cleanup::{
    BindingCleanupEffect, CleanupFuture, FactoryRunBindingRecord, RunBindingListRequest,
    RunBindingRevocation, RunBindingSessionAddress, SandboxReleaseEffect, TerminalCleanupArgs,
    TerminalCleanupPorts, TerminalCleanupWorkItems, TerminalDecisionSupersession, WorkItemLookup,
    create_terminal_stage_cleanup,
};
use serde_json::{Map, Value, json};

const FIXTURE: &str = include_str!("fixtures/terminal_cleanup.json");
const DEFAULT_TIME: &str = "2024-01-01T00:00:00.000Z";

struct Replay {
    input: Value,
    journal: Mutex<Vec<Value>>,
    calls: Mutex<HashMap<String, usize>>,
    clock_calls: AtomicUsize,
}

impl Replay {
    fn new(input: Value) -> Self {
        Self {
            input,
            journal: Mutex::new(Vec::new()),
            calls: Mutex::new(HashMap::new()),
            clock_calls: AtomicUsize::new(0),
        }
    }

    fn next_call(&self, name: &str) -> Result<usize, String> {
        let mut calls = self
            .calls
            .lock()
            .map_err(|_| "call counter poisoned".to_string())?;
        let next = match calls.get(name) {
            Some(count) => count.saturating_add(1),
            None => 1,
        };
        calls.insert(name.to_string(), next);
        Ok(next)
    }

    fn invoke(
        &self,
        name: &str,
        args: Value,
        result: Option<Value>,
    ) -> Result<Option<Value>, String> {
        let call_number = self.next_call(name)?;
        let mut entry = Map::new();
        entry.insert("call".to_string(), Value::String(name.to_string()));
        entry.insert("args".to_string(), args);
        let failure_key = format!("{name}#{call_number}");
        let failure = self
            .input
            .get("failures")
            .and_then(|failures| failures.get(&failure_key))
            .cloned();
        match failure {
            Some(failure) => {
                let message = match failure.get("message").and_then(Value::as_str) {
                    Some(message) => message.to_string(),
                    None => "simulated failure".to_string(),
                };
                entry.insert("error".to_string(), failure);
                self.journal
                    .lock()
                    .map_err(|_| "call journal poisoned".to_string())?
                    .push(Value::Object(entry));
                Err(message)
            }
            None => {
                if let Some(result) = &result {
                    entry.insert("result".to_string(), result.clone());
                }
                self.journal
                    .lock()
                    .map_err(|_| "call journal poisoned".to_string())?
                    .push(Value::Object(entry));
                Ok(result)
            }
        }
    }

    fn bindings(&self) -> Result<Vec<FactoryRunBindingRecord>, String> {
        let value = match self.input.get("bindings") {
            Some(value) => value.clone(),
            None => Value::Array(Vec::new()),
        };
        serde_json::from_value(value).map_err(|error| error.to_string())
    }

    fn current_binding(&self, session_id: &str) -> Result<Option<FactoryRunBindingRecord>, String> {
        let value = match self
            .input
            .get("sessions")
            .and_then(|sessions| sessions.get(session_id))
        {
            Some(value) => value.clone(),
            None => Value::Null,
        };
        match value {
            Value::Null => Ok(None),
            value => serde_json::from_value(value)
                .map(Some)
                .map_err(|error| error.to_string()),
        }
    }

    fn callback(&self, name: &str, binding: &FactoryRunBindingRecord) -> Result<(), String> {
        let args = serde_json::to_value(binding).map_err(|error| error.to_string())?;
        self.invoke(name, args, None).map(|_| ())
    }

    fn release(&self, args: &TerminalCleanupArgs) -> Result<Value, String> {
        let args = serde_json::to_value(args).map_err(|error| error.to_string())?;
        let result = self.input.get("releaseResult").cloned();
        match self.invoke("releaseSandboxes", args, result)? {
            Some(value) => Ok(value),
            None => Ok(Value::Null),
        }
    }

    fn now(&self) -> String {
        let index = self.clock_calls.fetch_add(1, Ordering::Relaxed);
        match self
            .input
            .get("clock")
            .and_then(Value::as_array)
            .and_then(|times| times.get(index))
            .and_then(Value::as_str)
        {
            Some(time) => time.to_string(),
            None => DEFAULT_TIME.to_string(),
        }
    }

    fn enabled(&self, callback: &str) -> bool {
        self.input
            .get("callbacks")
            .and_then(|callbacks| callbacks.get(callback))
            .and_then(Value::as_bool)
            .is_some_and(std::convert::identity)
    }
}

impl TerminalCleanupWorkItems for Replay {
    async fn list_run_bindings<'a>(
        &'a self,
        request: RunBindingListRequest<'a>,
    ) -> Result<Vec<FactoryRunBindingRecord>, String> {
        let bindings = self.bindings()?;
        let result = serde_json::to_value(&bindings).map_err(|error| error.to_string())?;
        self.invoke(
            "workItems.listRunBindings",
            json!([
                request.org_id,
                request.factory_project_id,
                request.work_item_id
            ]),
            Some(result),
        )?;
        Ok(bindings)
    }

    async fn get<'a>(&'a self, request: WorkItemLookup<'a>) -> Result<Option<Value>, String> {
        let result = match self.input.get("item") {
            Some(item) => item.clone(),
            None => Value::Null,
        };
        match self.invoke(
            "workItems.get",
            json!({"orgId": request.org_id, "id": request.id}),
            Some(result),
        )? {
            Some(Value::Null) | None => Ok(None),
            Some(item) => Ok(Some(item)),
        }
    }

    async fn find_run_binding_by_session<'a>(
        &'a self,
        address: RunBindingSessionAddress<'a>,
    ) -> Result<Option<FactoryRunBindingRecord>, String> {
        let args = serde_json::to_value(address).map_err(|error| error.to_string())?;
        let result = match self
            .input
            .get("sessions")
            .and_then(|sessions| sessions.get(address.session_id))
        {
            Some(result) => result.clone(),
            None => Value::Null,
        };
        self.invoke("workItems.findRunBindingBySession", args, Some(result))?;
        self.current_binding(address.session_id)
    }

    async fn revoke_run_bindings_for_work_item<'a>(
        &'a self,
        input: RunBindingRevocation<'a>,
    ) -> Result<u64, String> {
        let args = serde_json::to_value(&input).map_err(|error| error.to_string())?;
        let result = self
            .input
            .get("revokeResult")
            .and_then(Value::as_u64)
            .map_or(0, std::convert::identity);
        self.invoke(
            "workItems.revokeRunBindingsForWorkItem",
            args,
            Some(json!(result)),
        )?;
        Ok(result)
    }

    async fn supersede_terminal_decisions_for_work_item<'a>(
        &'a self,
        input: TerminalDecisionSupersession<'a>,
    ) -> Result<(), String> {
        let args = serde_json::to_value(&input).map_err(|error| error.to_string())?;
        self.invoke(
            "workItems.supersedeTerminalDecisionsForWorkItem",
            args,
            None,
        )
        .map(|_| ())
    }
}

struct ReplayBindingEffect<'a> {
    replay: &'a Replay,
    name: &'static str,
}

impl BindingCleanupEffect for ReplayBindingEffect<'_> {
    fn call<'a>(
        &'a self,
        binding: &'a FactoryRunBindingRecord,
    ) -> CleanupFuture<'a, Result<(), String>> {
        Box::pin(async move { self.replay.callback(self.name, binding) })
    }
}

struct ReplaySandboxEffect<'a>(&'a Replay);

impl SandboxReleaseEffect for ReplaySandboxEffect<'_> {
    fn call<'a>(
        &'a self,
        args: &'a TerminalCleanupArgs,
    ) -> CleanupFuture<'a, Result<Value, String>> {
        Box::pin(async move { self.0.release(args) })
    }
}

fn run_scenario(scenario: &Value) -> Result<(), String> {
    let input = scenario
        .get("input")
        .cloned()
        .ok_or_else(|| "scenario input missing".to_string())?;
    let args = input
        .get("args")
        .cloned()
        .ok_or_else(|| "cleanup arguments missing".to_string())?;
    let args: TerminalCleanupArgs =
        serde_json::from_value(args).map_err(|error| error.to_string())?;
    let replay = Replay::new(input);
    let reconcile = ReplayBindingEffect {
        replay: &replay,
        name: "reconcileBinding",
    };
    let abort = ReplayBindingEffect {
        replay: &replay,
        name: "abortSession",
    };
    let release = ReplaySandboxEffect(&replay);
    let now = || replay.now();
    let reconcile_binding = if replay.enabled("reconcile") {
        Some(&reconcile as &dyn BindingCleanupEffect)
    } else {
        None
    };
    let abort_session = if replay.enabled("abort") {
        Some(&abort as &dyn BindingCleanupEffect)
    } else {
        None
    };
    let release_sandboxes = if replay.enabled("release") {
        Some(&release as &dyn SandboxReleaseEffect)
    } else {
        None
    };
    let cleanup = create_terminal_stage_cleanup(TerminalCleanupPorts {
        work_items: &replay,
        reconcile_binding,
        abort_session,
        release_sandboxes,
        now: &now,
    });
    run_ready(cleanup.run(&args))?;
    let expected_outcome = json!({"status": "resolved"});
    if scenario.get("outcome") != Some(&expected_outcome) {
        return Err(format!("{} outcome differed", scenario_name(scenario)));
    }
    let expected_journal = scenario
        .get("journal")
        .ok_or_else(|| "scenario journal missing".to_string())?;
    let expected_journal = expected_journal
        .as_array()
        .ok_or_else(|| "scenario journal was not an array".to_string())?;
    let actual_journal = replay
        .journal
        .lock()
        .map_err(|_| "call journal poisoned".to_string())?;
    if actual_journal.as_slice() != expected_journal.as_slice() {
        let actual = Value::Array(actual_journal.clone());
        let expected = Value::Array(expected_journal.clone());
        let difference = match first_difference(&actual, &expected, "/journal") {
            Some(difference) => difference,
            None => "values differed".to_string(),
        };
        return Err(format!(
            "{} call journal differed at {difference}",
            scenario_name(scenario)
        ));
    }
    Ok(())
}

fn scenario_name(scenario: &Value) -> &str {
    match scenario.get("name").and_then(Value::as_str) {
        Some(name) => name,
        None => "unnamed scenario",
    }
}
fn first_difference(actual: &Value, expected: &Value, path: &str) -> Option<String> {
    if actual == expected {
        return None;
    }
    match (actual, expected) {
        (Value::Object(actual), Value::Object(expected)) => actual
            .keys()
            .chain(expected.keys())
            .find_map(|key| match (actual.get(key), expected.get(key)) {
                (Some(actual), Some(expected)) => {
                    first_difference(actual, expected, &format!("{path}/{key}"))
                }
                (Some(actual), None) => {
                    Some(format!("{path}/{key} unexpected actual value {actual:?}"))
                }
                (None, Some(expected)) => Some(format!(
                    "{path}/{key} missing actual value for {expected:?}"
                )),
                (None, None) => None,
            }),
        (Value::Array(actual), Value::Array(expected)) => actual
            .iter()
            .zip(expected)
            .enumerate()
            .find_map(|(index, (actual, expected))| {
                first_difference(actual, expected, &format!("{path}/{index}"))
            })
            .or_else(|| {
                if actual.len() == expected.len() {
                    None
                } else {
                    Some(format!(
                        "{path} length: expected {}, actual {}",
                        expected.len(),
                        actual.len()
                    ))
                }
            }),
        _ => Some(format!("{path}: expected {expected:?}, actual {actual:?}")),
    }
}

#[test]
fn terminal_cleanup_scenarios_match_original() -> Result<(), String> {
    let fixture: Value = serde_json::from_str(FIXTURE).map_err(|error| error.to_string())?;
    if fixture.get("export").and_then(Value::as_str) != Some("createTerminalStageCleanup") {
        return Err("fixture export differed".to_string());
    }
    let scenarios = fixture
        .get("scenarios")
        .and_then(Value::as_array)
        .ok_or_else(|| "fixture scenarios missing".to_string())?;
    scenarios.iter().try_for_each(run_scenario)
}

fn run_ready<F: Future>(future: F) -> Result<F::Output, String> {
    let mut context = Context::from_waker(Waker::noop());
    let mut future = Box::pin(future);
    match future.as_mut().poll(&mut context) {
        Poll::Ready(output) => Ok(output),
        Poll::Pending => Err("fixture cleanup unexpectedly suspended".to_string()),
    }
}

struct PendingGate {
    resolved: AtomicBool,
    waker: Mutex<Option<Waker>>,
}

impl PendingGate {
    fn resolve(&self) -> Result<(), String> {
        self.resolved.store(true, Ordering::Release);
        let waker = self
            .waker
            .lock()
            .map_err(|_| "pending callback waker poisoned".to_string())?
            .take();
        if let Some(waker) = waker {
            waker.wake();
        }
        Ok(())
    }
}

struct GateWait(Arc<PendingGate>);

impl Future for GateWait {
    type Output = Result<(), String>;

    fn poll(self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<Self::Output> {
        let gate = self.get_mut().0.as_ref();
        match gate.waker.lock() {
            Ok(mut slot) => {
                if gate.resolved.load(Ordering::Acquire) {
                    Poll::Ready(Ok(()))
                } else {
                    *slot = Some(context.waker().clone());
                    Poll::Pending
                }
            }
            Err(_) => Poll::Ready(Err("pending callback waker poisoned".to_string())),
        }
    }
}

struct PendingWorkItems {
    events: Mutex<Vec<&'static str>>,
}

impl PendingWorkItems {
    fn record(&self, event: &'static str) -> Result<(), String> {
        self.events
            .lock()
            .map_err(|_| "pending callback event journal poisoned".to_string())?
            .push(event);
        Ok(())
    }

    fn events(&self) -> Result<Vec<&'static str>, String> {
        self.events
            .lock()
            .map(|events| events.clone())
            .map_err(|_| "pending callback event journal poisoned".to_string())
    }
}

fn pending_binding() -> FactoryRunBindingRecord {
    FactoryRunBindingRecord {
        id: "binding".to_string(),
        org_id: "org".to_string(),
        factory_project_id: "project".to_string(),
        work_item_id: "item".to_string(),
        role: "worker".to_string(),
        thread_id: "thread".to_string(),
        resource_id: "resource".to_string(),
        session_id: "session".to_string(),
        branch: "main".to_string(),
        status: "active".to_string(),
        created_at: DEFAULT_TIME.to_string(),
        revoked_at: None,
        extra: Map::new(),
    }
}

impl TerminalCleanupWorkItems for PendingWorkItems {
    async fn list_run_bindings<'a>(
        &'a self,
        _request: RunBindingListRequest<'a>,
    ) -> Result<Vec<FactoryRunBindingRecord>, String> {
        self.record("list")?;
        Ok(vec![pending_binding()])
    }

    async fn get<'a>(&'a self, _request: WorkItemLookup<'a>) -> Result<Option<Value>, String> {
        self.record("get")?;
        Ok(Some(json!({"revision": 7})))
    }

    async fn find_run_binding_by_session<'a>(
        &'a self,
        _address: RunBindingSessionAddress<'a>,
    ) -> Result<Option<FactoryRunBindingRecord>, String> {
        self.record("find")?;
        Ok(None)
    }

    async fn revoke_run_bindings_for_work_item<'a>(
        &'a self,
        _input: RunBindingRevocation<'a>,
    ) -> Result<u64, String> {
        self.record("revoke")?;
        Ok(1)
    }

    async fn supersede_terminal_decisions_for_work_item<'a>(
        &'a self,
        _input: TerminalDecisionSupersession<'a>,
    ) -> Result<(), String> {
        self.record("supersede")?;
        Ok(())
    }
}

struct PendingReconcile<'a> {
    work_items: &'a PendingWorkItems,
    gate: Arc<PendingGate>,
}

impl BindingCleanupEffect for PendingReconcile<'_> {
    fn call<'a>(
        &'a self,
        _binding: &'a FactoryRunBindingRecord,
    ) -> CleanupFuture<'a, Result<(), String>> {
        Box::pin(async move {
            self.work_items.record("reconcile:start")?;
            GateWait(Arc::clone(&self.gate)).await?;
            self.work_items.record("reconcile:resolved")
        })
    }
}

fn assert_send<T: Send>(_: &T) {}

#[test]
fn pending_callback_blocks_later_effects_until_resolved() -> Result<(), String> {
    let work_items = PendingWorkItems {
        events: Mutex::new(Vec::new()),
    };
    let gate = Arc::new(PendingGate {
        resolved: AtomicBool::new(false),
        waker: Mutex::new(None),
    });
    let reconcile = PendingReconcile {
        work_items: &work_items,
        gate: Arc::clone(&gate),
    };
    let now = || DEFAULT_TIME.to_string();
    let cleanup = create_terminal_stage_cleanup(TerminalCleanupPorts {
        work_items: &work_items,
        reconcile_binding: Some(&reconcile),
        abort_session: None,
        release_sandboxes: None,
        now: &now,
    });
    let args = TerminalCleanupArgs {
        org_id: "org".to_string(),
        factory_project_id: "project".to_string(),
        work_item_id: "item".to_string(),
        revision: None,
        initiating_binding_id: None,
    };
    let mut future = Box::pin(cleanup.run(&args));
    assert_send(&future);
    let mut context = Context::from_waker(Waker::noop());
    if !matches!(future.as_mut().poll(&mut context), Poll::Pending) {
        return Err("cleanup did not suspend at the callback".to_string());
    }
    let before_resolution = work_items.events()?;
    let expected_before_resolution = ["list", "reconcile:start"];
    if before_resolution.as_slice() != expected_before_resolution {
        return Err(format!(
            "later effects ran before callback resolution: {before_resolution:?}"
        ));
    }
    gate.resolve()?;
    if !matches!(future.as_mut().poll(&mut context), Poll::Ready(())) {
        return Err("cleanup did not finish after callback resolution".to_string());
    }
    let after_resolution = work_items.events()?;
    let expected_after_resolution = [
        "list",
        "reconcile:start",
        "reconcile:resolved",
        "get",
        "revoke",
        "supersede",
    ];
    if after_resolution.as_slice() != expected_after_resolution {
        return Err(format!(
            "effect order differed after callback resolution: {after_resolution:?}"
        ));
    }
    Ok(())
}
