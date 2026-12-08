//! The session registry: `createSession` and `getSession`, keyed by session id.

use std::sync::{Arc, MutexGuard, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

use factory_live_sessions::live_session_controller::{LiveStore, SharedLiveStore, wait_all};
use factory_live_sessions::org_seed::seed_session_org;
use serde_json::{Map, Value};
use tokio::sync::watch;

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

/// The process's live sessions. The store is shared with the native `LiveSessionController`,
/// so a session is tracked in exactly one place.
#[derive(Default)]
pub struct SessionRegistry {
    store: SharedLiveStore<Arc<LiveSession>>,
}

/// What `create_session` does with an id before it creates a session.
enum Admission {
    /// A live session is tracked under the id: adopt it.
    Adopt(Arc<LiveSession>),
    /// A deletion of the id is in progress: wait for it, then decide again.
    Wait(Vec<watch::Receiver<bool>>),
    /// Nothing tracked or deleting under the id: create the session.
    Open,
}

impl SessionRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// The store the controller deletes and re-identifies sessions through.
    pub fn store(&self) -> SharedLiveStore<Arc<LiveSession>> {
        Arc::clone(&self.store)
    }

    fn lock(&self) -> MutexGuard<'_, LiveStore<Arc<LiveSession>>> {
        self.store.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The live session with this id, as `getSession` returns it.
    pub fn get_session(&self, id: &str) -> Option<Arc<LiveSession>> {
        self.lock().sessions.session(id).cloned()
    }

    /// The resource of the live session bound to `thread_id`, if one is.
    pub fn resource_for_thread(&self, thread_id: &str) -> Option<String> {
        let store = self.lock();
        let id = store.sessions.session_on_thread(thread_id)?;
        store
            .sessions
            .session(id)
            .map(|session| session.resource_id())
    }

    /// Return the live session for `spec.id`, creating it when absent. An existing session is
    /// adopted instead, as the shipped `createSession` does (see `adopt`). A deletion of the id
    /// still in progress is waited for first, so a replacement is published only after the
    /// deleted session has left the registry. The org seed runs before a new session is
    /// published, so nobody reads it unseeded.
    pub async fn create_session(
        &self,
        spec: SessionSpec,
    ) -> Result<Arc<LiveSession>, SessionError> {
        loop {
            match self.admission(&spec.id) {
                Admission::Adopt(existing) => return adopt(existing, &spec),
                Admission::Wait(deletions) => {
                    wait_all(deletions).await;
                    continue;
                }
                Admission::Open => {}
            }
            let mut session = LiveSession::new(
                spec.id.clone(),
                spec.owner_id.clone(),
                spec.resource_id.clone(),
                spec.thread_id.clone(),
                spec.project_id.clone(),
                spec.initial_state.clone(),
            );
            seed_session_org(&mut session, spec.org_id.as_deref())
                .unwrap_or_else(|never| match never {});
            let mut store = self.lock();
            if let Some(existing) = store.sessions.session(&spec.id).cloned() {
                drop(store);
                return adopt(existing, &spec);
            }
            if !store.deletions(&spec.id).is_empty() {
                continue;
            }
            let session = Arc::new(session);
            store.sessions.track(Arc::clone(&session), now_ms());
            return Ok(session);
        }
    }

    fn admission(&self, session_id: &str) -> Admission {
        let store = self.lock();
        if let Some(existing) = store.sessions.session(session_id) {
            return Admission::Adopt(Arc::clone(existing));
        }
        let deletions = store.deletions(session_id);
        if deletions.is_empty() {
            Admission::Open
        } else {
            Admission::Wait(deletions)
        }
    }
}

/// Wall-clock milliseconds, the clock the tracked sessions stamp their activity with.
fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| {
            u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX)
        })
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
    session.seed_org(spec.org_id.as_deref());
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
mod tests {
    use std::future::Future;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use factory_live_sessions::live_runs::{LiveRunRegistry, LiveSessionController};
    use factory_live_sessions::live_session_controller::{NativeLiveSessions, SessionHost};
    use serde_json::{Map, Value, json};
    use tokio::sync::Notify;

    use super::super::live::LiveSession;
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
    async fn recreating_under_another_explicit_resource_is_rejected() {
        let registry = SessionRegistry::new();
        registry
            .create_session(spec("s1", "r1", None))
            .await
            .unwrap_or_else(|e| panic!("{e}"));
        let err = registry.create_session(spec("s1", "r2", None)).await.err();
        assert_eq!(err, Some(SessionError::OtherResource("s1".to_owned())));
    }

    #[tokio::test]
    async fn recreating_without_a_resource_returns_the_live_session() {
        let registry = SessionRegistry::new();
        let first = registry
            .create_session(spec("s1", "r1", None))
            .await
            .unwrap_or_else(|e| panic!("{e}"));
        let omitted = SessionSpec {
            resource_explicit: false,
            ..spec("s1", "r2", None)
        };
        let second = registry
            .create_session(omitted)
            .await
            .unwrap_or_else(|e| panic!("{e}"));
        assert!(Arc::ptr_eq(&first, &second));
        assert_eq!(second.resource_id(), "r1");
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

    #[tokio::test]
    async fn resolved_org_clears_a_truthy_unresolved_marker() {
        let registry = SessionRegistry::new();
        let initial_state = Map::from_iter([("factoryOrgUnresolved".to_owned(), json!("yes"))]);
        let session = registry
            .create_session(SessionSpec {
                initial_state,
                ..spec("s1", "r1", Some("org-1"))
            })
            .await
            .unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(
            session.state().value("factoryOrgUnresolved"),
            Some(Value::Bool(false))
        );
    }

    #[tokio::test]
    async fn falsy_unresolved_marker_is_left_alone() {
        let registry = SessionRegistry::new();
        let initial_state = Map::from_iter([("factoryOrgUnresolved".to_owned(), json!(0))]);
        let session = registry
            .create_session(SessionSpec {
                initial_state,
                ..spec("s1", "r1", Some("org-1"))
            })
            .await
            .unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(
            session.state().value("factoryOrgUnresolved"),
            Some(json!(0))
        );
    }

    /// Replays `harness-recorder/fixtures/session-create-existing.json`, recorded from the
    /// shipped `createSession` (`agent-controller-uT4kW9LT.js:7726-7790`): re-creating a live
    /// session without a resource returns that same session, and its resource and thread stay.
    #[tokio::test]
    async fn an_omitted_resource_returns_the_existing_session_as_the_original_does() {
        let fixture: Value = serde_json::from_str(include_str!(
            "../../../parity/harness-recorder/fixtures/session-create-existing.json"
        ))
        .unwrap_or_else(|e| panic!("{e}"));
        let case = &fixture["cases"][0];
        let registry = SessionRegistry::new();
        let first = registry
            .create_session(spec("s1", "r1", None))
            .await
            .unwrap_or_else(|e| panic!("{e}"));
        let default = case["effectiveDefaultResourceId"]
            .as_str()
            .unwrap_or_default();
        let second = registry
            .create_session(SessionSpec {
                resource_explicit: false,
                ..spec("s1", default, None)
            })
            .await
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
    #[tokio::test]
    async fn a_repeated_create_switches_to_the_requested_thread() {
        let registry = SessionRegistry::new();
        registry
            .create_session(SessionSpec {
                thread_id: Some("t1".to_owned()),
                ..spec("s1", "r1", None)
            })
            .await
            .unwrap_or_else(|e| panic!("{e}"));
        let second = registry
            .create_session(SessionSpec {
                thread_id: Some("t2".to_owned()),
                ..spec("s1", "r1", None)
            })
            .await
            .unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(second.current_thread().as_deref(), Some("t2"));
    }

    /// The shipped truthiness test (`if (threadId && ...)`) ignores an empty thread id.
    #[tokio::test]
    async fn an_empty_thread_id_on_a_repeated_create_keeps_the_current_thread() {
        let registry = SessionRegistry::new();
        registry
            .create_session(SessionSpec {
                thread_id: Some("t1".to_owned()),
                ..spec("s1", "r1", None)
            })
            .await
            .unwrap_or_else(|e| panic!("{e}"));
        let second = registry
            .create_session(SessionSpec {
                thread_id: Some(String::new()),
                ..spec("s1", "r1", None)
            })
            .await
            .unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(second.current_thread().as_deref(), Some("t1"));
    }

    /// Holds the deletion's thread-lock release until the test lets it finish.
    #[derive(Default)]
    struct Gate {
        entered: Notify,
        proceed: Notify,
    }

    #[derive(Default)]
    struct GatedHost {
        gate: Arc<Gate>,
        deleted: Arc<AtomicUsize>,
    }

    impl SessionHost<Arc<LiveSession>> for GatedHost {
        fn abort_local(&self, _session: &mut Arc<LiveSession>) {}
        fn clear_and_release_lock(
            &self,
            _thread_id: &str,
        ) -> impl Future<Output = Result<(), String>> + Send {
            let gate = Arc::clone(&self.gate);
            async move {
                gate.entered.notify_one();
                gate.proceed.notified().await;
                Ok(())
            }
        }
        fn set_resource_id(&self, _session: &mut Arc<LiveSession>, _resource_id: &str) {}
        fn session_deleted(&self, _session: &Arc<LiveSession>) {
            self.deleted.fetch_add(1, Ordering::SeqCst);
        }
    }

    /// A create that lands while the id's deletion still holds the thread lock waits for the
    /// deletion, then publishes a replacement; it never adopts the session being deleted.
    #[tokio::test]
    async fn create_during_an_in_progress_deletion_waits_for_it() {
        let registry = Arc::new(SessionRegistry::new());
        let old = registry
            .create_session(SessionSpec {
                thread_id: Some("t1".to_owned()),
                ..spec("s1", "r1", None)
            })
            .await
            .unwrap_or_else(|e| panic!("{e}"));
        let host = GatedHost::default();
        let gate = Arc::clone(&host.gate);
        let deleted = Arc::clone(&host.deleted);
        let controller =
            NativeLiveSessions::new(host, Arc::new(LiveRunRegistry::default()), registry.store());
        let deletion = tokio::spawn(async move { controller.delete_session("s1").await });
        gate.entered.notified().await;

        let creating = tokio::spawn({
            let registry = Arc::clone(&registry);
            async move { registry.create_session(spec("s1", "r2", None)).await }
        });
        for _ in 0..16 {
            tokio::task::yield_now().await;
        }
        assert!(
            !creating.is_finished(),
            "create must wait for the deletion in progress"
        );

        gate.proceed.notify_one();
        deletion.await.expect("deletion task").expect("deletion");
        let replacement = creating
            .await
            .expect("create task")
            .unwrap_or_else(|e| panic!("{e}"));
        assert!(!Arc::ptr_eq(&replacement, &old));
        assert_eq!(deleted.load(Ordering::SeqCst), 1);
        let tracked = registry.get_session("s1").expect("replacement tracked");
        assert!(Arc::ptr_eq(&tracked, &replacement));
    }
}
