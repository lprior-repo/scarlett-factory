//! Native `LiveSessionController` over the materialized-session registry (`live_sessions`):
//! the `deleteSession` ordering of `AgentController` and `setResourceId` for the visibility
//! route. A deleted session's thread ends its runs (`live_runs`), parked ones included.

use std::collections::HashMap;
use std::future::Future;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use tokio::sync::watch;

use crate::live_runs::{LiveRunRegistry, LiveSessionController};
use crate::live_sessions::{LiveSession, LiveSessions};

/// What the native runtime does to a session during deletion and resource changes.
pub trait SessionHost<S>: Sync {
    /// `session.abort({ localOnly: true })`.
    fn abort_local(&self, session: &mut S);
    /// `session.thread.clearAndReleaseLock()` on the session's thread.
    fn clear_and_release_lock(
        &self,
        thread_id: &str,
    ) -> impl Future<Output = Result<(), String>> + Send;
    /// `session.setResourceId({ resourceId })`.
    fn set_resource_id(&self, session: &mut S, resource_id: &str);
    /// The deleted notification, fired once the session has left the registry.
    fn session_deleted(&self, session: &S);
}

struct Inner<S> {
    sessions: LiveSessions<S>,
    /// Deletions in progress, by session id. Each sender fires once its deletion has finished.
    deleting: HashMap<String, watch::Sender<bool>>,
}

/// What `set_resource_id` does once the registry lock is released.
enum ResourceStep {
    /// A deletion is in progress: wait for it, then leave the session alone.
    Wait(watch::Receiver<bool>),
    /// Release the thread lock, then change the identity.
    Release(Option<String>),
}

/// The sessions this process has materialized, with the controller operations on them.
pub struct NativeLiveSessions<S, H> {
    inner: Arc<Mutex<Inner<S>>>,
    runs: Arc<LiveRunRegistry>,
    host: Arc<H>,
}

impl<S: LiveSession, H: SessionHost<S>> NativeLiveSessions<S, H> {
    pub fn new(host: H, runs: Arc<LiveRunRegistry>) -> Self {
        Self {
            inner: Arc::new(Mutex::new(Inner {
                sessions: LiveSessions::new(),
                deleting: HashMap::new(),
            })),
            runs,
            host: Arc::new(host),
        }
    }

    /// Track a session materialized at `now_ms`.
    pub fn track(&self, session: S, now_ms: u64) {
        self.lock().sessions.track(session, now_ms);
    }

    fn lock(&self) -> MutexGuard<'_, Inner<S>> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The lock-only part of `set_resource_id`, kept sync so no guard crosses an await.
    fn begin_resource_change(&self, session_id: &str) -> Result<ResourceStep, String> {
        let guard = self.lock();
        if let Some(deletion) = guard.deleting.get(session_id) {
            return Ok(ResourceStep::Wait(deletion.subscribe()));
        }
        let session = guard
            .sessions
            .session(session_id)
            .ok_or_else(|| format!("no live session {session_id}"))?;
        Ok(ResourceStep::Release(session.thread_id()))
    }

    /// The identity change once the thread lock is released. A deletion that began during the
    /// release has already claimed the session, so the change is dropped rather than applied.
    fn finish_resource_change(&self, session_id: &str, resource_id: &str) -> Result<(), String> {
        let mut guard = self.lock();
        let Inner { sessions, deleting } = &mut *guard;
        if deleting.contains_key(session_id) {
            return Ok(());
        }
        let session = sessions
            .session_mut(session_id)
            .ok_or_else(|| format!("no live session {session_id}"))?;
        self.host.set_resource_id(session, resource_id);
        Ok(())
    }
}

impl<S, H> LiveSessionController for NativeLiveSessions<S, H>
where
    S: LiveSession + Send + 'static,
    H: SessionHost<S> + Send + Sync + 'static,
{
    fn live_session_exists(&self, session_id: &str) -> bool {
        self.lock().sessions.session(session_id).is_some()
    }

    /// The deletion runs on a spawned task, so a caller that stops waiting leaves it to finish,
    /// as `deleteSession`'s own promise does. Absent sessions, and sessions already being
    /// deleted, are a no-op. No lock is held across the lock release.
    async fn delete_session(&self, session_id: &str) -> Result<(), String> {
        let (thread_id, generation) = {
            let mut guard = self.lock();
            let Inner { sessions, deleting } = &mut *guard;
            if deleting.contains_key(session_id) {
                return Ok(());
            }
            let Some(generation) = sessions.generation(session_id) else {
                return Ok(());
            };
            let Some(session) = sessions.session_mut(session_id) else {
                return Ok(());
            };
            self.host.abort_local(session);
            let thread_id = session.thread_id();
            deleting.insert(session_id.to_owned(), watch::channel(false).0);
            (thread_id, generation)
        };
        let inner = Arc::clone(&self.inner);
        let runs = Arc::clone(&self.runs);
        let host = Arc::clone(&self.host);
        let session_id = session_id.to_owned();
        let deletion = tokio::spawn(async move {
            let released = match &thread_id {
                Some(thread_id) => host.clear_and_release_lock(thread_id).await,
                None => Ok(()),
            };
            if let Some(thread_id) = &thread_id {
                runs.finish_thread(thread_id);
            }
            let mut guard = inner.lock().unwrap_or_else(PoisonError::into_inner);
            let Inner { sessions, deleting } = &mut *guard;
            if let Some(done) = deleting.remove(&session_id) {
                done.send_replace(true);
            }
            if let Some(session) = sessions.untrack_generation(&session_id, generation) {
                host.session_deleted(&session);
            }
            released
        });
        deletion.await.map_err(|error| error.to_string())?
    }

    /// `setResourceId` waits out a deletion in progress and then leaves the session alone.
    /// Otherwise the thread lock is released first (a release failure is ignored), and only
    /// then does the identity change.
    async fn set_resource_id(&self, session_id: &str, resource_id: &str) -> Result<(), String> {
        match self.begin_resource_change(session_id)? {
            ResourceStep::Wait(mut deletion) => {
                // `wait_for` errs only once the sender is gone, which the deletion never does
                // before it fires.
                let _ = deletion.wait_for(|done| *done).await;
                Ok(())
            }
            ResourceStep::Release(thread_id) => {
                if let Some(thread_id) = &thread_id {
                    let _ = self.host.clear_and_release_lock(thread_id).await;
                }
                self.finish_resource_change(session_id, resource_id)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::live_sessions::PendingSuspension;

    struct FakeSession {
        id: String,
        thread: Option<String>,
        resource: String,
    }

    impl LiveSession for FakeSession {
        fn id(&self) -> &str {
            &self.id
        }
        fn is_running(&self) -> bool {
            false
        }
        fn thread_id(&self) -> Option<String> {
            self.thread.clone()
        }
        fn project_id(&self) -> Option<String> {
            None
        }
        fn pending_suspensions(&self) -> Vec<PendingSuspension> {
            Vec::new()
        }
    }

    /// Holds the first thread-lock release until the test lets it finish.
    #[derive(Default)]
    struct Gate {
        entered: tokio::sync::Notify,
        proceed: tokio::sync::Notify,
    }

    #[derive(Default)]
    struct FakeHost {
        log: Mutex<Vec<String>>,
        release_error: Option<String>,
        gate: Option<Arc<Gate>>,
    }

    impl FakeHost {
        fn record(&self, entry: String) {
            self.log
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(entry);
        }
    }

    impl SessionHost<FakeSession> for FakeHost {
        fn abort_local(&self, session: &mut FakeSession) {
            self.record(format!("abort:{}", session.id));
        }
        fn clear_and_release_lock(
            &self,
            thread_id: &str,
        ) -> impl Future<Output = Result<(), String>> + Send {
            self.record(format!("release:{thread_id}"));
            let release = self.release_error.clone();
            let gate = self.gate.clone();
            async move {
                if let Some(gate) = gate {
                    gate.entered.notify_one();
                    gate.proceed.notified().await;
                }
                release.map_or(Ok(()), Err)
            }
        }
        fn set_resource_id(&self, session: &mut FakeSession, resource_id: &str) {
            session.resource = resource_id.to_owned();
        }
        fn session_deleted(&self, session: &FakeSession) {
            self.record(format!("deleted:{}", session.id));
        }
    }

    fn controller(
        release_error: Option<&str>,
        runs: Arc<LiveRunRegistry>,
    ) -> NativeLiveSessions<FakeSession, FakeHost> {
        let host = FakeHost {
            log: Mutex::default(),
            release_error: release_error.map(str::to_owned),
            gate: None,
        };
        let controller = NativeLiveSessions::new(host, runs);
        controller.track(
            FakeSession {
                id: "s1".to_owned(),
                thread: Some("t1".to_owned()),
                resource: "r0".to_owned(),
            },
            0,
        );
        controller
    }

    fn log(controller: &NativeLiveSessions<FakeSession, FakeHost>) -> Vec<String> {
        controller
            .host
            .log
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    #[tokio::test]
    async fn delete_aborts_releases_then_untracks_and_notifies() {
        let controller = controller(None, Arc::new(LiveRunRegistry::default()));
        assert!(controller.live_session_exists("s1"));
        assert_eq!(controller.delete_session("s1").await, Ok(()));
        assert!(!controller.live_session_exists("s1"));
        assert_eq!(log(&controller), ["abort:s1", "release:t1", "deleted:s1"]);
    }

    #[tokio::test]
    async fn a_deletion_begun_during_the_release_leaves_the_identity_alone() {
        let gate = Arc::new(Gate::default());
        let host = FakeHost {
            gate: Some(gate.clone()),
            ..FakeHost::default()
        };
        let controller = NativeLiveSessions::new(host, Arc::new(LiveRunRegistry::default()));
        controller.track(
            FakeSession {
                id: "s1".to_owned(),
                thread: Some("t1".to_owned()),
                resource: "r0".to_owned(),
            },
            0,
        );
        let change = controller.set_resource_id("s1", "r9");
        let deletion_begins = async {
            gate.entered.notified().await;
            controller
                .lock()
                .deleting
                .insert("s1".to_owned(), tokio::sync::watch::channel(false).0);
            gate.proceed.notify_one();
        };
        let (result, ()) = tokio::join!(change, deletion_begins);
        assert_eq!(result, Ok(()));
        let resource = controller
            .lock()
            .sessions
            .session("s1")
            .map(|session| session.resource.clone());
        assert_eq!(resource, Some("r0".to_owned()));
    }

    #[tokio::test]
    async fn a_replacement_tracked_during_the_release_survives_the_deletion() {
        let gate = Arc::new(Gate::default());
        let host = FakeHost {
            gate: Some(gate.clone()),
            ..FakeHost::default()
        };
        let controller = NativeLiveSessions::new(host, Arc::new(LiveRunRegistry::default()));
        controller.track(
            FakeSession {
                id: "s1".to_owned(),
                thread: Some("t1".to_owned()),
                resource: "r0".to_owned(),
            },
            0,
        );
        let replacement = async {
            gate.entered.notified().await;
            controller.track(
                FakeSession {
                    id: "s1".to_owned(),
                    thread: Some("t2".to_owned()),
                    resource: "r7".to_owned(),
                },
                1,
            );
            gate.proceed.notify_one();
        };
        let (result, ()) = tokio::join!(controller.delete_session("s1"), replacement);
        assert_eq!(result, Ok(()));
        let resource = controller
            .lock()
            .sessions
            .session("s1")
            .map(|session| session.resource.clone());
        assert_eq!(resource, Some("r7".to_owned()));
    }

    #[tokio::test]
    async fn failed_release_still_untracks_and_notifies() {
        let controller = controller(Some("lock busy"), Arc::new(LiveRunRegistry::default()));
        assert_eq!(
            controller.delete_session("s1").await,
            Err("lock busy".to_owned())
        );
        assert!(!controller.live_session_exists("s1"));
        assert_eq!(log(&controller), ["abort:s1", "release:t1", "deleted:s1"]);
    }

    #[tokio::test]
    async fn a_deletion_finishes_after_its_caller_stops_waiting() {
        let controller = controller(None, Arc::new(LiveRunRegistry::default()));
        let _ = tokio::time::timeout(Duration::ZERO, controller.delete_session("s1")).await;
        for _ in 0..8 {
            tokio::task::yield_now().await;
        }
        assert!(!controller.live_session_exists("s1"));
        assert_eq!(log(&controller), ["abort:s1", "release:t1", "deleted:s1"]);
    }

    #[tokio::test]
    async fn delete_ends_parked_runs_on_the_session_thread() {
        let runs = Arc::new(LiveRunRegistry::default());
        let controller = controller(None, Arc::clone(&runs));
        let mut run = runs.begin_run("t1", "run-1", true);
        run.agent_end(true);
        drop(run);
        assert_eq!(controller.delete_session("s1").await, Ok(()));
        assert!(!runs.any_blocking_run(&["t1".to_owned()]));
    }

    #[tokio::test]
    async fn deleting_an_absent_session_touches_nothing() {
        let controller = controller(None, Arc::new(LiveRunRegistry::default()));
        assert_eq!(controller.delete_session("missing").await, Ok(()));
        assert!(controller.live_session_exists("s1"));
        assert!(log(&controller).is_empty());
    }

    #[tokio::test]
    async fn set_resource_id_updates_the_tracked_session() {
        let controller = controller(None, Arc::new(LiveRunRegistry::default()));
        assert_eq!(controller.set_resource_id("s1", "r9").await, Ok(()));
        assert_eq!(log(&controller), ["release:t1"]);
        let guard = controller.lock();
        assert_eq!(
            guard.sessions.session("s1").map(|s| s.resource.as_str()),
            Some("r9")
        );
    }

    #[tokio::test]
    async fn set_resource_id_on_absent_session_is_an_error() {
        let controller = controller(None, Arc::new(LiveRunRegistry::default()));
        assert!(controller.set_resource_id("missing", "r9").await.is_err());
    }
}
