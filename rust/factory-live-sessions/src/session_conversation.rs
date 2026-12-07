//! Port of `startUserSessionConversation` in `routes/source-control-sessions.js`: get-or-create
//! the live conversation of a user session on its own thread, seed its org (a failure only
//! warns), then write its project keys when it has a project.
//!
//! Shared by the sandbox start route (`session_sandbox_start`) and the project session create
//! route. The AgentController create call itself is host-owned behind [`ConversationController`].

use serde_json::{Map, Value};

use crate::org_seed::{SessionOrgStore, seed_session_org};
use crate::session_sandbox_start::{HostError, ORG_SEED_WARNING, StartSession};

/// The controller operations a conversation open needs.
pub trait ConversationController {
    type Live: ConversationLive;

    /// Create the session on its thread, with the tenant user in the request context.
    fn create_session(
        &self,
        session: &StartSession,
        resource_id: &str,
    ) -> Result<Self::Live, HostError>;
    /// Log a warning. The message and the error text are passed separately.
    fn warn(&self, message: &str, error: &str);
}

/// One live conversation: its org state and its session state.
pub trait ConversationLive: SessionOrgStore<Error = HostError> {
    /// Merge `updates` into the session state (`live.state.set`).
    fn set_state(&mut self, updates: Map<String, Value>) -> Result<(), HostError>;
}

/// The resource a session lives under for its visibility: its Factory's once shared, its
/// owner's while private (`userSessionResourceFor`).
pub fn user_session_resource(session: &StartSession, org_visibility: bool) -> String {
    match non_empty(session.factory_project_id.as_deref()) {
        Some(project) if org_visibility => project.to_owned(),
        _ => session.user_id.clone(),
    }
}

/// `startUserSessionConversation`: create the session, seed its org, then write the project keys.
pub fn open_user_session_conversation<C: ConversationController>(
    controller: &C,
    session: &StartSession,
    resource_id: &str,
) -> Result<C::Live, HostError> {
    let mut live = controller.create_session(session, resource_id)?;
    if let Err(error) = seed_session_org(&mut live, Some(&session.org_id)) {
        controller.warn(ORG_SEED_WARNING, &error.0);
    }
    if let Some(updates) = project_updates(session) {
        live.set_state(updates)?;
    }
    Ok(live)
}

fn project_updates(session: &StartSession) -> Option<Map<String, Value>> {
    let project = non_empty(session.factory_project_id.as_deref())?;
    let mut updates = Map::new();
    updates.insert(
        "factoryProjectId".to_owned(),
        Value::String(project.to_owned()),
    );
    if let Some(repository) = non_empty(session.project_repository_id.as_deref()) {
        updates.insert(
            "projectRepositoryId".to_owned(),
            Value::String(repository.to_owned()),
        );
    }
    Some(updates)
}

fn non_empty(value: Option<&str>) -> Option<&str> {
    value.filter(|text| !text.is_empty())
}
