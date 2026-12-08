//! The session registry: `createSession` and `getSession`, keyed by session id.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use factory_live_sessions::org_seed::seed_session_org;
use serde_json::{Map, Value};

use super::live::LiveSession;

/// Creation inputs. The caller resolves defaults first: `id` falls back to the resource id,
/// `owner_id` to the controller id, and `resource_id` to the controller's resource or id.
#[derive(Debug, Clone)]
pub struct SessionSpec {
    pub id: String,
    pub owner_id: String,
    pub resource_id: String,
    pub org_id: Option<String>,
    pub initial_state: Map<String, Value>,
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum SessionError {
    #[error("Session {0} belongs to another resource")]
    OtherResource(String),
}

#[derive(Debug, Default)]
pub struct SessionRegistry {
    sessions: Mutex<HashMap<String, Arc<LiveSession>>>,
}

impl SessionRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    fn lock(&self) -> MutexGuard<'_, HashMap<String, Arc<LiveSession>>> {
        self.sessions.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The live session with this id, as `getSession` returns it.
    pub fn get_session(&self, id: &str) -> Option<Arc<LiveSession>> {
        self.lock().get(id).cloned()
    }

    /// Return the live session for `spec.id`, creating it when absent. The org seed
    /// runs before the session is published, so nobody reads it unseeded.
    /// Errors when the live session belongs to another resource.
    pub fn create_session(
        &self,
        spec: SessionSpec,
    ) -> Result<Arc<LiveSession>, SessionError> {
        if let Some(existing) = self.get_session(&spec.id) {
            return check_resource(existing, &spec.resource_id);
        }
        let resource_id = spec.resource_id.clone();
        let mut session = LiveSession::new(
            spec.id.clone(),
            spec.owner_id,
            spec.resource_id,
            spec.initial_state,
        );
        seed_session_org(&mut session, spec.org_id.as_deref())
            .unwrap_or_else(|never| match never {});
        let mut sessions = self.lock();
        if let Some(existing) = sessions.get(&spec.id) {
            return check_resource(existing.clone(), &resource_id);
        }
        let session = Arc::new(session);
        sessions.insert(spec.id, session.clone());
        Ok(session)
    }
}

fn check_resource(
    session: Arc<LiveSession>,
    resource_id: &str,
) -> Result<Arc<LiveSession>, SessionError> {
    if session.resource_id() == resource_id {
        Ok(session)
    } else {
        Err(SessionError::OtherResource(session.id().to_owned()))
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use serde_json::json;

    use super::{SessionError, SessionRegistry, SessionSpec};

    fn spec(id: &str, resource_id: &str, org_id: Option<&str>) -> SessionSpec {
        SessionSpec {
            id: id.to_owned(),
            owner_id: "owner-1".to_owned(),
            resource_id: resource_id.to_owned(),
            org_id: org_id.map(str::to_owned),
            initial_state: serde_json::Map::new(),
        }
    }

    #[tokio::test]
    async fn recreating_a_live_session_returns_the_same_session() {
        let registry = SessionRegistry::new();
        let first = registry
            .create_session(spec("s1", "r1", None))
            .await
            .unwrap_or_else(|e| panic!("{e}"));
        let second = registry
            .create_session(spec("s1", "r1", None))
            .await
            .unwrap_or_else(|e| panic!("{e}"));
        assert!(Arc::ptr_eq(&first, &second));
        let found = registry
            .get_session("s1")
            .unwrap_or_else(|| panic!("missing"));
        assert!(Arc::ptr_eq(&first, &found));
    }

    #[tokio::test]
    async fn recreating_under_another_resource_is_rejected() {
        let registry = SessionRegistry::new();
        registry
            .create_session(spec("s1", "r1", None))
            .await
            .unwrap_or_else(|e| panic!("{e}"));
        let err = registry.create_session(spec("s1", "r2", None)).await.err();
        assert_eq!(err, Some(SessionError::OtherResource("s1".to_owned())));
    }

    #[tokio::test]
    async fn org_seed_is_written_before_the_session_is_published() {
        let registry = SessionRegistry::new();
        let session = registry
            .create_session(spec("s1", "r1", Some("org-1")))
            .await
            .unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(session.state().value("factoryOrgId"), Some(json!("org-1")));
        assert_eq!(session.state().value("factoryOrgUnresolved"), None);
    }
}
