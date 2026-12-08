//! One live session: identity, thread binding, and state. Mirrors the session record `createSession` builds.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};

use factory_live_sessions::live_sessions::PendingSuspension;
use factory_live_sessions::org_seed::{OrgState, OrgUpdates, SessionOrgStore, plan_org_seed};
use factory_live_sessions::session_conversation::ConversationLive;
use factory_live_sessions::session_sandbox_start::{HostError, StartLive};
use mastra_sandbox::local_sandbox::LocalSandboxSpec;
use serde_json::{Map, Value};
use mastra_harness::run::EventSink;

use super::display_state::DisplayState;
use super::start_hook::{RepoPlan, RepoStartHooks};
use super::state::LiveSessionState;
use super::workspace::{LocalWorkspace, NoStartHooks};

/// A session the registry tracks. Identity fields are fixed at creation; the thread, the
/// turn count, the pending approvals and the state change through `&self`.
#[derive(Debug)]
pub struct LiveSession {
    id: String,
    owner_id: String,
    resource_id: String,
    thread_id: Mutex<Option<String>>,
    project_id: Option<String>,
    active_turns: AtomicUsize,
    pending: Mutex<Vec<PendingSuspension>>,
    state: LiveSessionState,
    workspace: Mutex<Option<Attached>>,
    display: Mutex<DisplayState>,
}

/// The attached workspace and the hooks its start runs: the repository hooks when the session has a
/// repository plan, else none.
#[derive(Debug)]
struct Attached {
    workspace: LocalWorkspace,
    repo: Option<RepoStartHooks>,
}

impl LiveSession {
    pub(super) fn new(
        id: String,
        owner_id: String,
        resource_id: String,
        thread_id: Option<String>,
        project_id: Option<String>,
        initial_state: Map<String, Value>,
        display: DisplayState,
    ) -> Self {
        Self {
            id,
            owner_id,
            resource_id,
            thread_id: Mutex::new(thread_id),
            project_id,
            active_turns: AtomicUsize::new(0),
            pending: Mutex::new(Vec::new()),
            state: LiveSessionState::new(initial_state),
            workspace: Mutex::new(None),
            display: Mutex::new(display),
        }
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn owner_id(&self) -> &str {
        &self.owner_id
    }

    pub fn resource_id(&self) -> &str {
        &self.resource_id
    }

    pub fn state(&self) -> &LiveSessionState {
        &self.state
    }

    /// The thread the session is bound to now, which a thread switch changes.
    pub fn current_thread(&self) -> Option<String> {
        self.thread_slot().clone()
    }

    fn thread_slot(&self) -> MutexGuard<'_, Option<String>> {
        self.thread_id
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    fn pending_slot(&self) -> MutexGuard<'_, Vec<PendingSuspension>> {
        self.pending.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn workspace_slot(&self) -> MutexGuard<'_, Option<Attached>> {
        self.workspace
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    fn display_slot(&self) -> MutexGuard<'_, DisplayState> {
        self.display.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The display state folded from this session's events, as `GET /sessions/:id` projects it.
    pub fn display_state(&self) -> DisplayState {
        self.display_slot().clone()
    }

    /// The session's accumulated token tally, the value persisted as the thread's `tokenUsage`.
    pub fn token_usage(&self) -> Value {
        self.display_slot().token_usage()
    }

    /// Attach the session's workspace host, built from the sandbox spec the session runs in.
    pub fn attach_workspace(&self, spec: &LocalSandboxSpec, repo: Option<RepoPlan>) {
        *self.workspace_slot() = Some(Attached {
            workspace: LocalWorkspace::new(spec),
            repo: repo.map(|plan| RepoStartHooks::new(spec.clone(), plan)),
        });
    }

    /// Bind the session to `thread_id`, as `session.thread.switch` does.
    pub(super) fn switch_thread(&self, thread_id: &str, saved_usage: Option<&Value>) {
        *self.thread_slot() = Some(thread_id.to_owned());
        *self.display_slot() = DisplayState::restored(saved_usage);
    }

    /// Count a turn as in flight; the session is running while any turn is.
    pub(super) fn begin_turn(&self) {
        self.active_turns.fetch_add(1, Ordering::AcqRel);
    }

    pub(super) fn end_turn(&self) {
        self.active_turns.fetch_sub(1, Ordering::AcqRel);
    }

    /// Fold one turn's events into the pending approvals, as the dist's event reducer does:
    /// `tool_approval_required` adds the call (once, in arrival order) and `tool_end` drops it.
    pub(super) fn record_events(&self, events: &[Value]) {
        let mut display = self.display_slot();
        for event in events {
            display.apply(event);
        }
        let mut pending = self.pending_slot();
        for event in events {
            let Some(tool_call_id) = event.get("toolCallId").and_then(Value::as_str) else {
                continue;
            };
            match event.get("type").and_then(Value::as_str) {
                Some("tool_approval_required") => {
                    if !pending.iter().any(|p| p.tool_call_id == tool_call_id) {
                        pending.push(PendingSuspension {
                            tool_call_id: tool_call_id.to_owned(),
                            tool_name: event
                                .get("toolName")
                                .and_then(Value::as_str)
                                .unwrap_or_default()
                                .to_owned(),
                        });
                    }
                }
                Some("tool_end") => pending.retain(|p| p.tool_call_id != tool_call_id),
                _ => {}
            }
        }
    }

    /// Seed the org state for `org_id`, as `seedSessionOrg` runs on every `createSession`.
    pub(super) fn seed_org(&self, org_id: Option<&str>) -> Result<(), HostError> {
        let state = self.read_org_state()?;
        if let Some(updates) = plan_org_seed(&state, org_id) {
            self.apply_org_updates(&updates);
        }
        Ok(())
    }

    pub(super) fn apply_org_updates(&self, updates: &OrgUpdates) {
        if let Some(org_id) = &updates.factory_org_id {
            self.state.set("factoryOrgId", Value::from(org_id.as_str()));
        }
        if let Some(unresolved) = updates.factory_org_unresolved {
            self.state
                .set("factoryOrgUnresolved", Value::from(unresolved));
        }
    }

    /// Merge `updates` into the session state, as `live.state.set` does.
    pub(super) fn merge_state(&self, updates: Map<String, Value>) {
        self.state.merge(updates);
    }
}

impl LiveSession {
    /// Whether a turn is in flight: the session is running while any turn is.
    pub fn turn_running(&self) -> bool {
        self.active_turns.load(Ordering::Acquire) > 0
    }
}

impl factory_live_sessions::live_sessions::LiveSession for LiveSession {
    fn id(&self) -> &str {
        &self.id
    }

    fn is_running(&self) -> bool {
        self.turn_running()
    }

    fn thread_id(&self) -> Option<String> {
        self.current_thread()
    }

    fn project_id(&self) -> Option<String> {
        self.project_id.clone()
    }

    fn pending_suspensions(&self) -> Vec<PendingSuspension> {
        self.pending_slot().clone()
    }
}

/// JS truthiness of a stored state value: `null`, `false`, `0` and `""` are falsy.
fn js_truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::Number(number) => number.as_f64().is_some_and(|float| float != 0.0),
        Value::String(text) => !text.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

impl SessionOrgStore for LiveSession {
    type Error = HostError;

    fn read_org_state(&self) -> Result<OrgState, HostError> {
        let factory_org_id = self
            .state
            .value("factoryOrgId")
            .and_then(|value| value.as_str().map(str::to_owned));
        // Read with JS truthiness, as `seedSessionOrg` tests the marker.
        let factory_org_unresolved = self
            .state
            .value("factoryOrgUnresolved")
            .map(|value| js_truthy(&value));
        Ok(OrgState {
            factory_org_id,
            factory_org_unresolved,
        })
    }

    fn write_org_state(&mut self, updates: &OrgUpdates) -> Result<(), HostError> {
        self.apply_org_updates(updates);
        Ok(())
    }
}

impl ConversationLive for LiveSession {
    fn set_state(&mut self, updates: serde_json::Map<String, Value>) -> Result<(), HostError> {
        self.state.merge(updates);
        Ok(())
    }
}

impl StartLive for LiveSession {
    fn has_sandbox_start(&self) -> bool {
        self.workspace_slot().is_some()
    }

    fn start_sandbox(&self) -> Result<(), HostError> {
        let mut slot = self.workspace_slot();
        let attached = slot
            .as_mut()
            .ok_or_else(|| HostError("This session has no sandbox to start.".to_owned()))?;
        let started = match attached.repo.as_mut() {
            Some(hooks) => attached.workspace.start(hooks),
            None => attached.workspace.start(&mut NoStartHooks),
        };
        started
            .map(|_| ())
            .map_err(|error| HostError(error.to_string()))
    }
}

impl EventSink for LiveSession {
    fn emit(&self, event: &Value) {
        self.record_events(std::slice::from_ref(event));
    }
}
