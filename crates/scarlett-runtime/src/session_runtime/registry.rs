use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use crate::live_sessions::session_sandbox_start::HostError;
use crate::workspace::local_sandbox::LocalFactorySandbox;
use crate::workspace::local_sandbox::SandboxEnv;
use serde_json::{Map, Value};

use super::live::LiveSession;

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
    #[error(transparent)]
    Host(#[from] HostError),
}

#[derive(Debug)]
pub struct SessionRegistry {
    sessions: Mutex<HashMap<String, Arc<LiveSession>>>,
    pub(super) sandboxes: LocalFactorySandbox,
    #[cfg(target_os = "linux")]
    pub(super) workspace_registrations: super::workspace_registration::Registrations,
}

impl SessionRegistry {
    pub fn new(sandboxes: LocalFactorySandbox) -> Self {
        Self {
            sessions: Mutex::new(HashMap::new()),
            sandboxes,
            #[cfg(target_os = "linux")]
            workspace_registrations: super::workspace_registration::Registrations::default(),
        }
    }

    fn lock(&self) -> MutexGuard<'_, HashMap<String, Arc<LiveSession>>> {
        self.sessions.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn workspace_factory(&self) -> &LocalFactorySandbox {
        &self.sandboxes
    }

    pub fn get_session(&self, id: &str) -> Option<Arc<LiveSession>> {
        self.lock().get(id).cloned()
    }

    pub fn create_session(&self, spec: SessionSpec) -> Result<Arc<LiveSession>, SessionError> {
        let mut sessions = self.lock();
        if let Some(existing) = sessions.get(&spec.id).cloned() {
            drop(sessions);
            return adopt(existing, &spec);
        }
        let session = LiveSession::new(
            spec.id.clone(),
            spec.owner_id.clone(),
            spec.resource_id.clone(),
            spec.thread_id.clone(),
            spec.project_id.clone(),
            spec.initial_state.clone(),
        );
        session.attach_workspace(&self.sandboxes.create(&spec.id));
        session
            .seed_org(spec.org_id.as_deref())
            .map_err(SessionError::Host)?;
        let session = Arc::new(session);
        sessions.insert(spec.id, session.clone());
        Ok(session)
    }
}

fn adopt(session: Arc<LiveSession>, spec: &SessionSpec) -> Result<Arc<LiveSession>, SessionError> {
    let session = check_resource(session, &spec.resource_id, spec.resource_explicit)?;
    if let Some(thread_id) = spec
        .thread_id
        .as_deref()
        .filter(|thread| !thread.is_empty())
        && session.current_thread().as_deref() != Some(thread_id)
    {
        session.switch_thread(thread_id);
    }
    session.seed_org(spec.org_id.as_deref())?;
    Ok(session)
}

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

pub fn test_registry() -> SessionRegistry {
    let sandboxes = LocalFactorySandbox::new(
        "/unused/sandboxes",
        SandboxEnv::Fixed(std::collections::BTreeMap::new()),
    );
    SessionRegistry::new(sandboxes)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Barrier};
    use std::thread;

    use serde_json::{Map, Value, json};

    use super::{SessionError, SessionSpec, test_registry};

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
    fn concurrent_creation_builds_one_sandbox_and_publishes_one_session() {
        let sandbox_creations = Arc::new(AtomicUsize::new(0));
        let observed_creations = Arc::clone(&sandbox_creations);
        let sandboxes = crate::workspace::local_sandbox::LocalFactorySandbox::new(
            "/unused/sandboxes",
            crate::workspace::local_sandbox::SandboxEnv::PerSession(Box::new(move |_| {
                observed_creations.fetch_add(1, Ordering::SeqCst);
                BTreeMap::new()
            })),
        );
        let registry = Arc::new(super::SessionRegistry::new(sandboxes));
        let barrier = Arc::new(Barrier::new(8));
        let workers: Vec<_> = (0..8)
            .map(|_| {
                let registry = Arc::clone(&registry);
                let barrier = Arc::clone(&barrier);
                thread::spawn(move || {
                    barrier.wait();
                    registry
                        .create_session(spec("shared", "resource", Some("org")))
                        .unwrap_or_else(|error| panic!("{error}"))
                })
            })
            .collect();

        let sessions: Vec<_> = workers
            .into_iter()
            .map(|worker| worker.join().unwrap_or_else(|_| panic!("worker panicked")))
            .collect();
        assert!(
            sessions
                .iter()
                .all(|session| Arc::ptr_eq(&sessions[0], session))
        );
        assert_eq!(sandbox_creations.load(Ordering::SeqCst), 1);
        assert_eq!(
            sessions[0].state().value("factoryOrgId"),
            Some(json!("org"))
        );
    }

    #[test]
    fn recreating_a_live_session_returns_the_same_session() {
        let registry = test_registry();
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
        let registry = test_registry();
        registry
            .create_session(spec("s1", "r1", None))
            .unwrap_or_else(|e| panic!("{e}"));
        let err = registry.create_session(spec("s1", "r2", None)).err();
        assert_eq!(err, Some(SessionError::OtherResource("s1".to_owned())));
    }

    #[test]
    fn recreating_without_a_resource_returns_the_live_session() {
        let registry = test_registry();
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
        let registry = test_registry();
        let session = registry
            .create_session(spec("s1", "r1", Some("org-1")))
            .unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(session.state().value("factoryOrgId"), Some(json!("org-1")));
        assert_eq!(session.state().value("factoryOrgUnresolved"), None);
    }

    #[test]
    fn resolved_org_clears_a_truthy_unresolved_marker() {
        let registry = test_registry();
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
        let registry = test_registry();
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

    #[test]
    fn a_repeated_create_switches_to_the_requested_thread() {
        let registry = test_registry();
        registry
            .create_session(SessionSpec {
                thread_id: Some("t1".to_owned()),
                ..spec("s1", "r1", None)
            })
            .unwrap_or_else(|e| panic!("{e}"));
        let second = registry
            .create_session(SessionSpec {
                thread_id: Some("t2".to_owned()),
                ..spec("s1", "r1", None)
            })
            .unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(second.current_thread().as_deref(), Some("t2"));
    }

    #[test]
    fn an_empty_thread_id_on_a_repeated_create_keeps_the_current_thread() {
        let registry = test_registry();
        registry
            .create_session(SessionSpec {
                thread_id: Some("t1".to_owned()),
                ..spec("s1", "r1", None)
            })
            .unwrap_or_else(|e| panic!("{e}"));
        let second = registry
            .create_session(SessionSpec {
                thread_id: Some(String::new()),
                ..spec("s1", "r1", None)
            })
            .unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(second.current_thread().as_deref(), Some("t1"));
    }
}
