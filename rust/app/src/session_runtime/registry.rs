//! The session registry: `createSession` and `getSession`, keyed by session id.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use factory_live_sessions::org_seed::seed_session_org;
use factory_live_sessions::live_sessions::{LiveSession as _, PendingSuspension};
use factory_live_sessions::session_sandbox_start::HostError;
use mastra_sandbox::local_sandbox::LocalFactorySandbox;
#[cfg(test)]
use mastra_sandbox::local_sandbox::SandboxEnv;
use mastra_settings::initial_state::BootSnapshot;
use serde_json::{Map, Value};

use super::live::LiveSession;
use super::start_hook::RepoPlan;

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
    /// The repository plan the session workspace materializes on start; `None` runs no repo setup.
    pub repo: Option<RepoPlan>,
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
    boot: Option<BootSnapshot>,
    sandboxes: LocalFactorySandbox,
}

impl SessionRegistry {
    /// A registry whose new sessions run in `sandboxes`' spec for their id.
    pub fn new(sandboxes: LocalFactorySandbox) -> Self {
        Self {
            sessions: Mutex::new(HashMap::new()),
            boot: None,
            sandboxes,
        }
    }

    /// A registry whose new sessions seed `initialState` from the boot settings snapshot.
    pub fn with_boot(boot: BootSnapshot, sandboxes: LocalFactorySandbox) -> Self {
        Self {
            sessions: Mutex::default(),
            boot: Some(boot),
            sandboxes,
        }
    }

    /// The boot snapshot new sessions seed from, when the app loaded settings at boot.
    pub fn boot(&self) -> Option<&BootSnapshot> {
        self.boot.as_ref()
    }

    /// The `initialState` a new session starts with: the boot snapshot's `globalInitialState`,
    /// overridden key by key by the caller's `initialState`, as `BootSnapshot::initial_state`
    /// layers `config_initial` over the same seed.
    fn initial_state(&self, spec: &SessionSpec) -> Map<String, Value> {
        let mut state = self
            .boot
            .as_ref()
            .map(|boot| boot.global_seed().clone())
            .unwrap_or_default();
        state.extend(spec.initial_state.clone());
        state
    }

    fn lock(&self) -> MutexGuard<'_, HashMap<String, Arc<LiveSession>>> {
        self.sessions.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The live session with this id, as `getSession` returns it.
    pub fn get_session(&self, id: &str) -> Option<Arc<LiveSession>> {
        self.lock().get(id).cloned()
    }

    /// The suspension the live session `id` holds open for `tool_call_id`, if any. Only the
    /// session's own pending list is read; a call that is not held here is not parked here.
    pub fn parked_suspension_for(&self, id: &str, tool_call_id: &str) -> Option<PendingSuspension> {
        self.get_session(id)?
            .pending_suspensions()
            .into_iter()
            .find(|pending| pending.tool_call_id == tool_call_id)
    }

    /// Return the live session for `spec.id`, creating it when absent. The org seed runs
    /// before a new session is published, so nobody reads it unseeded. An existing session
    /// is adopted instead, as the shipped `createSession` does (see `adopt`).
    pub fn create_session(&self, spec: SessionSpec) -> Result<Arc<LiveSession>, SessionError> {
        if let Some(existing) = self.get_session(&spec.id) {
            return adopt(existing, &spec);
        }
        let initial_state = self.initial_state(&spec);
        let mut session = LiveSession::new(
            spec.id.clone(),
            spec.owner_id.clone(),
            spec.resource_id.clone(),
            spec.thread_id.clone(),
            spec.project_id.clone(),
            initial_state,
        );
        session.attach_workspace(&self.sandboxes.create(&spec.id), spec.repo.clone());
        seed_session_org(&mut session, spec.org_id.as_deref()).map_err(SessionError::Host)?;
        let mut sessions = self.lock();
        if let Some(existing) = sessions.get(&spec.id).cloned() {
            drop(sessions);
            return adopt(existing, &spec);
        }
        let session = Arc::new(session);
        sessions.insert(spec.id, session.clone());
        Ok(session)
    }
}

/// Adopt the live session for a repeated `createSession`: check the named resource, switch
/// to the requested thread when it differs, and re-seed the org. An omitted resource returns
/// the session as-is: the shipped FGA check runs only with a configured FGA provider, and
/// Scarlett configures none. An empty thread id is ignored, as the shipped truthiness test does.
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

/// The shipped `createSession` rejects only a resource the caller named.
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
pub(crate) fn test_sandboxes() -> LocalFactorySandbox {
    LocalFactorySandbox::new(
        "/unused/sandboxes",
        SandboxEnv::Fixed(std::collections::BTreeMap::new()),
    )
}

#[cfg(test)]
pub(crate) fn test_registry() -> SessionRegistry {
    SessionRegistry::new(test_sandboxes())
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use serde_json::{Map, Value, json};

    use super::{SessionError, SessionRegistry, SessionSpec, test_registry, test_sandboxes};
    use mastra_settings::initial_state::BootSnapshot;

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
            repo: None,
        }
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
                repo: None,
                ..spec("s1", "r1", Some("org-1"))
            })
            .unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(
            session.state().value("factoryOrgUnresolved"),
            Some(Value::Bool(false))
        );
    }

    #[test]
    fn a_new_session_starts_from_the_boot_snapshot_and_the_callers_state_overrides_it() {
        let mut settings = mastra_settings::model::Settings::defaults();
        settings.doc["preferences"]["yolo"] = json!(false);
        settings.doc["models"]["subagentModels"] = json!({"explore": "m2"});
        let boot = BootSnapshot::new(&settings, &[], true);
        let registry = SessionRegistry::with_boot(boot, test_sandboxes());
        let initial_state = Map::from_iter([("yolo".to_owned(), json!("caller"))]);
        let session = registry
            .create_session(SessionSpec {
                initial_state,
                ..spec("s1", "r1", None)
            })
            .unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(session.state().value("yolo"), Some(json!("caller")));
        assert_eq!(
            session.state().value("subagentModelId_explore"),
            Some(json!("m2"))
        );
    }

    #[test]
    fn falsy_unresolved_marker_is_left_alone() {
        let registry = test_registry();
        let initial_state = Map::from_iter([("factoryOrgUnresolved".to_owned(), json!(0))]);
        let session = registry
            .create_session(SessionSpec {
                initial_state,
                repo: None,
                ..spec("s1", "r1", Some("org-1"))
            })
            .unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(
            session.state().value("factoryOrgUnresolved"),
            Some(json!(0))
        );
    }

    /// Replays `harness-recorder/fixtures/session-create-existing.json`, recorded from the
    /// shipped `createSession` (`agent-controller-uT4kW9LT.js:7726-7790`): re-creating a live
    /// session without a resource returns that same session, and its resource and thread stay.
    #[test]
    fn an_omitted_resource_returns_the_existing_session_as_the_original_does() {
        let fixture: Value = serde_json::from_str(include_str!(
            "../../../parity/harness-recorder/fixtures/session-create-existing.json"
        ))
        .unwrap_or_else(|e| panic!("{e}"));
        let case = &fixture["cases"][0];
        let registry = test_registry();
        let first = registry
            .create_session(spec("s1", "r1", None))
            .unwrap_or_else(|e| panic!("{e}"));
        let default = case["effectiveDefaultResourceId"]
            .as_str()
            .unwrap_or_default();
        let second = registry
            .create_session(SessionSpec {
                resource_explicit: false,
                ..spec("s1", default, None)
            })
            .unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(
            json!(Arc::ptr_eq(&first, &second)),
            case["secondCreate"]["sameObject"]
        );
        assert_eq!(
            json!(second.resource_id()),
            case["secondCreate"]["resourceId"]
        );
        assert_eq!(
            json!(first.current_thread() == second.current_thread()),
            case["sameThread"]
        );
    }

    /// Shipped `createSession` (`agent-controller-uT4kW9LT.js:7761-7773`): a repeated create
    /// with a different thread id switches the live session to that thread.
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

    /// The shipped truthiness test (`if (threadId && ...)`) ignores an empty thread id.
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
