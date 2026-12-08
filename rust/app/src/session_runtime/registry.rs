//! The session registry: `createSession` and `getSession`, keyed by session id.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use factory_live_sessions::org_seed::seed_session_org;
use serde_json::{Map, Value};

use super::live::LiveSession;

/// Creation inputs. The caller resolves defaults first: `id` falls back to the resource id,
/// `owner_id` to the controller id, and `resource_id` to the controller's resource or id.
/// `resource_explicit` records whether the caller named `resourceId` itself.
#[derive(Debug, Clone)]
pub struct SessionSpec {
    pub id: String,
    pub owner_id: String,
    pub resource_id: String,
    pub resource_explicit: bool,
    pub org_id: Option<String>,
    pub thread_id: Option<String>,
    pub project_id: Option<String>,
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
    pub fn create_session(&self, spec: SessionSpec) -> Result<Arc<LiveSession>, SessionError> {
        let SessionSpec {
            id,
            owner_id,
            resource_id,
            resource_explicit,
            org_id,
            thread_id,
            project_id,
            initial_state,
        } = spec;
        if let Some(existing) = self.get_session(&id) {
            return check_resource(existing, &resource_id, resource_explicit);
        }
        let mut session = LiveSession::new(
            id.clone(),
            owner_id,
            resource_id.clone(),
            thread_id,
            project_id,
            initial_state,
        );
        seed_session_org(&mut session, org_id.as_deref()).unwrap_or_else(|never| match never {});
        let mut sessions = self.lock();
        if let Some(existing) = sessions.get(&id) {
            return check_resource(existing.clone(), &resource_id, resource_explicit);
        }
        let session = Arc::new(session);
        sessions.insert(id, session.clone());
        Ok(session)
    }
}

/// The shipped `createSession` rejects only a resource the caller named. An omitted one
/// returns the live session as-is; its FGA gate is not ported here.
fn check_resource(
    session: Arc<LiveSession>,
    resource_id: &str,
    resource_explicit: bool,
) -> Result<Arc<LiveSession>, SessionError> {
    if resource_explicit && session.resource_id() != resource_id {
        Err(SessionError::OtherResource(session.id().to_owned()))
    } else {
        Ok(session)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use serde_json::{Map, Value, json};

    use super::{SessionError, SessionRegistry, SessionSpec};

    fn spec(id: &str, resource_id: &str, org_id: Option<&str>) -> SessionSpec {
        SessionSpec {
            id: id.to_owned(),
            owner_id: "owner-1".to_owned(),
            resource_id: resource_id.to_owned(),
            resource_explicit: true,
            org_id: org_id.map(str::to_owned),
            thread_id: None,
            project_id: None,
            initial_state: Map::new(),
        }
    }

    #[test]
    fn recreating_a_live_session_returns_the_same_session() {
        let registry = SessionRegistry::new();
        let first = registry
            .create_session(spec("s1", "r1", None))
            .unwrap_or_else(|e| panic!("{e}"));
        let second = registry
            .create_session(spec("s1", "r1", None))
            .unwrap_or_else(|e| panic!("{e}"));
        assert!(Arc::ptr_eq(&first, &second));
        let found = registry
            .get_session("s1")
            .unwrap_or_else(|| panic!("missing"));
        assert!(Arc::ptr_eq(&first, &found));
    }

    #[test]
    fn recreating_under_another_explicit_resource_is_rejected() {
        let registry = SessionRegistry::new();
        registry
            .create_session(spec("s1", "r1", None))
            .unwrap_or_else(|e| panic!("{e}"));
        let err = registry.create_session(spec("s1", "r2", None)).err();
        assert_eq!(err, Some(SessionError::OtherResource("s1".to_owned())));
    }

    #[test]
    fn recreating_without_a_resource_returns_the_live_session() {
        let registry = SessionRegistry::new();
        let first = registry
            .create_session(spec("s1", "r1", None))
            .unwrap_or_else(|e| panic!("{e}"));
        let omitted = SessionSpec {
            resource_explicit: false,
            ..spec("s1", "r2", None)
        };
        let second = registry
            .create_session(omitted)
            .unwrap_or_else(|e| panic!("{e}"));
        assert!(Arc::ptr_eq(&first, &second));
        assert_eq!(second.resource_id(), "r1");
    }

    #[test]
    fn org_seed_is_written_before_the_session_is_published() {
        let registry = SessionRegistry::new();
        let session = registry
            .create_session(spec("s1", "r1", Some("org-1")))
            .unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(session.state().value("factoryOrgId"), Some(json!("org-1")));
        assert_eq!(session.state().value("factoryOrgUnresolved"), None);
    }

    #[test]
    fn resolved_org_clears_a_truthy_unresolved_marker() {
        let registry = SessionRegistry::new();
        let initial_state = Map::from_iter([("factoryOrgUnresolved".to_owned(), json!("yes"))]);
        let session = registry
            .create_session(SessionSpec {
                initial_state,
                ..spec("s1", "r1", Some("org-1"))
            })
            .unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(
            session.state().value("factoryOrgUnresolved"),
            Some(Value::Bool(false))
        );
    }

    #[test]
    fn falsy_unresolved_marker_is_left_alone() {
        let registry = SessionRegistry::new();
        let initial_state = Map::from_iter([("factoryOrgUnresolved".to_owned(), json!(0))]);
        let session = registry
            .create_session(SessionSpec {
                initial_state,
                ..spec("s1", "r1", Some("org-1"))
            })
            .unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(
            session.state().value("factoryOrgUnresolved"),
            Some(json!(0))
        );
    }
}
