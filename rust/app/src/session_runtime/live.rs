//! One live session: identity, thread binding, and state. Mirrors the session record `createSession` builds.

use std::convert::Infallible;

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
    state: LiveSessionState,
}

impl LiveSession {
    pub(super) fn new(
        id: String,
        owner_id: String,
        resource_id: String,
        initial_state: Map<String, Value>,
    ) -> Self {
        Self {
            id,
            owner_id,
            resource_id,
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
}

impl SessionOrgStore for LiveSession {
    type Error = Infallible;

    fn read_org_state(&self) -> Result<OrgState, Infallible> {
        let factory_org_id = self
            .state
            .value("factoryOrgId")
            .and_then(|value| value.as_str().map(str::to_owned));
        let factory_org_unresolved = self
            .state
            .value("factoryOrgUnresolved")
            .and_then(|value| value.as_bool());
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
