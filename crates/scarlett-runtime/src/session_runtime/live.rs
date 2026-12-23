#[cfg(target_os = "linux")]
use std::sync::atomic::AtomicBool;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};

use crate::live_sessions::live_sessions::PendingSuspension;
use crate::live_sessions::org_seed::{OrgState, OrgUpdates, SessionOrgStore, plan_org_seed};
use crate::live_sessions::session_conversation::ConversationLive;
use crate::live_sessions::session_sandbox_start::{HostError, StartLive};
use crate::workspace::local_sandbox::LocalSandboxSpec;
use serde_json::{Map, Value};

use super::state::LiveSessionState;
use super::workspace::{LocalWorkspace, NoStartHooks};

#[derive(Debug)]
pub struct LiveSession {
    id: String,
    owner_id: String,
    resource_id: String,
    thread_id: Mutex<Option<String>>,
    project_id: Option<String>,
    active_turns: AtomicUsize,
    pending: Mutex<Vec<PendingSuspension>>,
    org_seed_gate: Mutex<()>,
    state: LiveSessionState,
    workspace: Mutex<Option<LocalWorkspace>>,
    #[cfg(target_os = "linux")]
    checkout_retired: AtomicBool,
    #[cfg(target_os = "linux")]
    pub(super) checkout_gate: tokio::sync::Mutex<()>,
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
            resource_id,
            thread_id: Mutex::new(thread_id),
            project_id,
            active_turns: AtomicUsize::new(0),
            pending: Mutex::new(Vec::new()),
            org_seed_gate: Mutex::new(()),
            state: LiveSessionState::new(initial_state),
            workspace: Mutex::new(None),
            #[cfg(target_os = "linux")]
            checkout_retired: AtomicBool::new(false),
            #[cfg(target_os = "linux")]
            checkout_gate: tokio::sync::Mutex::new(()),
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

    fn workspace_slot(&self) -> MutexGuard<'_, Option<LocalWorkspace>> {
        self.workspace
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    #[cfg(target_os = "linux")]
    pub(super) fn workspace_running(&self) -> bool {
        self.workspace_slot()
            .as_ref()
            .is_some_and(LocalWorkspace::is_running)
    }

    #[cfg(target_os = "linux")]
    pub(super) fn checkout_retired(&self) -> bool {
        self.checkout_retired.load(Ordering::Acquire)
    }

    #[cfg(target_os = "linux")]
    pub(super) fn retire_checkout(&self) {
        self.checkout_retired.store(true, Ordering::Release);
    }

    #[cfg(target_os = "linux")]
    pub(super) fn stop_checkout(&self) -> Result<(), super::workspace_registration::PublishError> {
        if let Some(workspace) = self.workspace_slot().as_mut() {
            workspace.stop(&mut NoStartHooks).map_err(|error| {
                super::workspace_registration::PublishError::Materialization(error.to_string())
            })?;
        }
        Ok(())
    }

    pub(super) fn attach_workspace(&self, spec: &LocalSandboxSpec) {
        *self.workspace_slot() = Some(LocalWorkspace::new(spec));
    }

    pub(super) fn switch_thread(&self, thread_id: &str) {
        *self.thread_slot() = Some(thread_id.to_owned());
    }

    pub(super) fn begin_turn(&self) {
        self.active_turns.fetch_add(1, Ordering::AcqRel);
    }

    pub(super) fn end_turn(&self) {
        self.active_turns.fetch_sub(1, Ordering::AcqRel);
    }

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

    pub(super) fn seed_org(&self, org_id: Option<&str>) -> Result<(), HostError> {
        let _seed_guard = self
            .org_seed_gate
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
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

    pub(super) fn merge_state(&self, updates: Map<String, Value>) {
        self.state.merge(updates);
    }
}

impl crate::live_sessions::live_sessions::LiveSession for LiveSession {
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

#[cfg(all(test, target_os = "linux"))]
mod workspace_running_tests {
    use std::sync::{Arc, mpsc};
    use std::thread;
    use std::time::Duration;

    use crate::workspace::local_sandbox::LocalSandboxSpec;

    use super::super::workspace::NoStartHooks;
    use super::LiveSession;

    #[test]
    fn workspace_running_waits_for_a_contended_workspace_lock() {
        let session = Arc::new(LiveSession::new(
            "session".to_owned(),
            "owner".to_owned(),
            "resource".to_owned(),
            None,
            None,
            serde_json::Map::new(),
        ));
        let root = tempfile::tempdir().unwrap_or_else(|error| panic!("{error}"));
        session.attach_workspace(&LocalSandboxSpec {
            id: "session".to_owned(),
            working_directory: root.path().join("sandbox").to_string_lossy().into_owned(),
            timeout_ms: 30_000,
            env: Default::default(),
        });
        session
            .workspace_slot()
            .as_mut()
            .unwrap_or_else(|| panic!("workspace missing"))
            .start(&mut NoStartHooks)
            .unwrap_or_else(|error| panic!("{error}"));

        let workspace_guard = session.workspace_slot();
        let (started_tx, started_rx) = mpsc::channel();
        let (result_tx, result_rx) = mpsc::channel();
        let worker_session = Arc::clone(&session);
        let worker = thread::spawn(move || {
            started_tx.send(()).unwrap_or_else(|_| panic!("test ended"));
            result_tx
                .send(worker_session.workspace_running())
                .unwrap_or_else(|_| panic!("test ended"));
        });
        started_rx
            .recv()
            .unwrap_or_else(|_| panic!("worker did not start"));
        assert!(result_rx.recv_timeout(Duration::from_millis(100)).is_err());
        drop(workspace_guard);
        assert!(
            result_rx
                .recv_timeout(Duration::from_secs(1))
                .unwrap_or_else(|_| panic!("workspace status stayed blocked"))
        );
        worker.join().unwrap_or_else(|_| panic!("worker panicked"));
    }
}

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
        #[cfg(target_os = "linux")]
        if self.checkout_retired() {
            return Err(HostError(
                "This session's workspace has been retired.".to_owned(),
            ));
        }
        let attached = slot
            .as_mut()
            .ok_or_else(|| HostError("This session has no sandbox to start.".to_owned()))?;
        attached
            .start(&mut NoStartHooks)
            .map(|_| ())
            .map_err(|error| HostError(error.to_string()))
    }
}
