use serde_json::{Map, Value};

use crate::org_seed::{SessionOrgStore, seed_session_org};
use crate::session_sandbox_start::{HostError, ORG_SEED_WARNING, StartSession};

pub trait ConversationController {
    type Live: ConversationLive;

    fn create_session(
        &self,
        session: &StartSession,
        resource_id: &str,
    ) -> Result<Self::Live, HostError>;
    fn warn(&self, message: &str, error: &str);
}

pub trait ConversationLive: SessionOrgStore<Error = HostError> {
    fn set_state(&mut self, updates: Map<String, Value>) -> Result<(), HostError>;
}

pub fn user_session_resource(session: &StartSession, org_visibility: bool) -> String {
    match non_empty(session.factory_project_id.as_deref()) {
        Some(project) if org_visibility => project.to_owned(),
        _ => session.user_id.clone(),
    }
}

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
