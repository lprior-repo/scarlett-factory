//! One live session: identity, thread binding, and state. Mirrors the session record `createSession` builds.

use std::convert::Infallible;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};

use factory_live_sessions::live_sessions::PendingSuspension;
use factory_live_sessions::org_seed::{OrgState, OrgUpdates, SessionOrgStore, plan_org_seed};
use serde_json::{Map, Value};
use tokio::sync::watch;

use super::state::LiveSessionState;

/// A session the registry tracks. Identity fields are fixed at creation; the thread, the
/// turn count, the pending approvals and the state change through `&self`.
#[derive(Debug)]
pub struct LiveSession {
    id: String,
    owner_id: String,
    resource_id: Mutex<String>,
    thread_id: Mutex<Option<String>>,
    project_id: Option<String>,
    active_turns: AtomicUsize,
    /// Bumped on each abort; the turns in flight end when it changes.
    abort: watch::Sender<u64>,
    pending: Mutex<Vec<PendingSuspension>>,
    state: LiveSessionState,
}

impl LiveSession {
    pub(super) fn new(
        id: String,
        owner_id: String,
        resource_id: String,
        thread_id: Option<String>,
        project_id: Option<String>,
        initial_state: Map<String, Value>,
    ) -> Self {
        Self {
            id,
            owner_id,
            resource_id: Mutex::new(resource_id),
            thread_id: Mutex::new(thread_id),
            project_id,
            active_turns: AtomicUsize::new(0),
            abort: watch::channel(0).0,
            pending: Mutex::new(Vec::new()),
            state: LiveSessionState::new(initial_state),
        }
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn owner_id(&self) -> &str {
        &self.owner_id
    }

    pub fn resource_id(&self) -> String {
        self.resource_slot().clone()
    }

    fn resource_slot(&self) -> MutexGuard<'_, String> {
        self.resource_id
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// `session.setResourceId({ resourceId })`.
    pub(super) fn set_resource_id(&self, resource_id: &str) {
        *self.resource_slot() = resource_id.to_owned();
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

    /// Bind the session to `thread_id`, as `session.thread.switch` does.
    pub(super) fn switch_thread(&self, thread_id: &str) {
        *self.thread_slot() = Some(thread_id.to_owned());
    }

    /// Count a turn as in flight; the session is running while any turn is.
    pub(super) fn begin_turn(&self) {
        self.active_turns.fetch_add(1, Ordering::AcqRel);
    }

    pub(super) fn end_turn(&self) {
        self.active_turns.fetch_sub(1, Ordering::AcqRel);
    }

    /// Subscribe to the session's aborts, from now until the turn ends.
    pub(super) fn abort_signal(&self) -> watch::Receiver<u64> {
        self.abort.subscribe()
    }

    /// `session.abort({ localOnly: true })`: clear the pending approvals and end the turns in flight.
    pub(super) fn abort_local(&self) {
        self.pending_slot().clear();
        self.abort.send_modify(|generation| *generation += 1);
    }

    /// Fold one turn's events into the pending approvals, as the dist's event reducer does:
    /// `tool_approval_required` adds the call (once, in arrival order) and `tool_end` drops it.
    pub(super) fn record_events(&self, events: &[Value]) {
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
    pub(super) fn seed_org(&self, org_id: Option<&str>) {
        let state = self.read_org_state().unwrap_or_else(|never| match never {});
        if let Some(updates) = plan_org_seed(&state, org_id) {
            self.apply_org_updates(&updates);
        }
    }

    fn apply_org_updates(&self, updates: &OrgUpdates) {
        if let Some(org_id) = &updates.factory_org_id {
            self.state.set("factoryOrgId", Value::from(org_id.as_str()));
        }
        if let Some(unresolved) = updates.factory_org_unresolved {
            self.state
                .set("factoryOrgUnresolved", Value::from(unresolved));
        }
    }
}

impl factory_live_sessions::live_sessions::LiveSession for LiveSession {
    fn id(&self) -> &str {
        &self.id
    }

    fn is_running(&self) -> bool {
        self.active_turns.load(Ordering::Acquire) > 0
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
    type Error = Infallible;

    fn read_org_state(&self) -> Result<OrgState, Infallible> {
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

    fn write_org_state(&mut self, updates: &OrgUpdates) -> Result<(), Infallible> {
        self.apply_org_updates(updates);
        Ok(())
    }
}
