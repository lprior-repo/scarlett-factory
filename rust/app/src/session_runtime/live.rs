//! One live session: identity, thread binding, and state. Mirrors the session record `createSession` builds.

use std::convert::Infallible;
use std::sync::atomic::{AtomicBool, Ordering};

use factory_live_sessions::live_sessions::PendingSuspension;
use factory_live_sessions::org_seed::{OrgState, OrgUpdates, SessionOrgStore};
use serde_json::{Map, Value};

use super::state::LiveSessionState;

/// A session the registry tracks. Identity fields are fixed at creation; state changes
/// through `&self`.
#[derive(Debug)]
pub struct LiveSession {
    id: String,
    owner_id: String,
    resource_id: String,
    thread_id: Option<String>,
    project_id: Option<String>,
    running: AtomicBool,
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
            resource_id,
            thread_id,
            project_id,
            running: AtomicBool::new(false),
            state: LiveSessionState::new(initial_state),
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

    /// Set while a turn is in flight; `send_message` holds it for the turn's duration.
    pub(super) fn set_running(&self, running: bool) {
        self.running.store(running, Ordering::Release);
    }
}

impl factory_live_sessions::live_sessions::LiveSession for LiveSession {
    fn id(&self) -> &str {
        &self.id
    }

    fn is_running(&self) -> bool {
        self.running.load(Ordering::Acquire)
    }

    fn thread_id(&self) -> Option<&str> {
        self.thread_id.as_deref()
    }

    fn project_id(&self) -> Option<&str> {
        self.project_id.as_deref()
    }

    /// The approval stream that parks a run is not on this branch yet, so no suspension is recorded.
    fn pending_suspensions(&self) -> Vec<PendingSuspension> {
        Vec::new()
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
        if let Some(org_id) = &updates.factory_org_id {
            self.state.set("factoryOrgId", Value::from(org_id.as_str()));
        }
        if let Some(unresolved) = updates.factory_org_unresolved {
            self.state
                .set("factoryOrgUnresolved", Value::from(unresolved));
        }
        Ok(())
    }
}
