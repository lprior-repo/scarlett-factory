//! Controller adapter for the native sandbox start route: binds `session_sandbox_start` to the
//! session registry, so a start either finds the live session or opens it on its thread first.

use std::sync::Arc;

use factory_live_sessions::org_seed::{OrgState, OrgUpdates, SessionOrgStore};
use factory_live_sessions::session_conversation::{ConversationController, ConversationLive};
use factory_live_sessions::session_sandbox_start::{
    HostError, StartController, StartLive, StartOutcome, StartSession, start_sandbox,
};
use serde_json::{Map, Value};

use super::{LiveSession, SessionError, SessionRegistry, SessionSpec};

/// A live session as the start route sees it: shared with the registry.
pub struct SessionHandle(Arc<LiveSession>);

impl SessionOrgStore for SessionHandle {
    type Error = HostError;

    fn read_org_state(&self) -> Result<OrgState, HostError> {
        self.0.read_org_state()
    }

    fn write_org_state(&mut self, updates: &OrgUpdates) -> Result<(), HostError> {
        self.0.apply_org_updates(updates);
        Ok(())
    }
}

impl ConversationLive for SessionHandle {
    fn set_state(&mut self, updates: Map<String, Value>) -> Result<(), HostError> {
        self.0.merge_state(updates);
        Ok(())
    }
}

impl StartLive for SessionHandle {
    fn has_sandbox_start(&self) -> bool {
        self.0.has_sandbox_start()
    }

    fn start_sandbox(&self) -> Result<(), HostError> {
        self.0.start_sandbox()
    }
}

/// The registry-backed controller one start runs against. `memory` is resolved by the caller
/// only when the session is not yet live, since that is the only path that asks for it.
struct RegistryStartController<'a> {
    registry: &'a SessionRegistry,
    memory: Option<Result<String, HostError>>,
}

impl ConversationController for RegistryStartController<'_> {
    type Live = SessionHandle;

    fn create_session(
        &self,
        session: &StartSession,
        resource_id: &str,
    ) -> Result<SessionHandle, HostError> {
        let spec = SessionSpec {
            id: session.session_id.clone(),
            owner_id: session.user_id.clone(),
            resource_id: resource_id.to_owned(),
            resource_explicit: true,
            org_id: Some(session.org_id.clone()),
            thread_id: Some(session.session_id.clone()),
            project_id: session.factory_project_id.clone(),
            initial_state: Map::new(),
            repo: None,
        };
        self.registry
            .create_session(spec)
            .map(SessionHandle)
            .map_err(|error| match error {
                SessionError::Host(host) => host,
                other => HostError(other.to_string()),
            })
    }

    fn warn(&self, message: &str, error: &str) {
        eprintln!("{message} {error}");
    }
}

impl StartController for RegistryStartController<'_> {
    fn get_session(&self, session_id: &str) -> Result<Option<SessionHandle>, HostError> {
        Ok(self.registry.get_session(session_id).map(SessionHandle))
    }

    fn memory_resource_id(&self, _session: &StartSession) -> Result<String, HostError> {
        match &self.memory {
            Some(resolved) => resolved.clone(),
            None => Err(HostError(
                "The session's memory resource was not resolved.".to_owned(),
            )),
        }
    }

    fn log_error(&self, message: &str, session_id: &str, error: &str) {
        eprintln!("{message} sessionId={session_id} error={error}");
    }
}

/// Run the start route's sandbox start off the async runtime: process spawns block.
/// `memory` must be `Some` exactly when the session is not yet live.
pub async fn start_session_sandbox(
    registry: Arc<SessionRegistry>,
    memory: Option<Result<String, HostError>>,
    session: StartSession,
) -> StartOutcome {
    let joined = tokio::task::spawn_blocking(move || {
        let controller = RegistryStartController {
            registry: &registry,
            memory,
        };
        start_sandbox(&controller, &session)
    })
    .await;
    match joined {
        Ok(outcome) => outcome,
        Err(error) => StartOutcome::Failed(error.to_string()),
    }
}
