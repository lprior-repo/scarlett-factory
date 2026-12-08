//! Native `LiveSessionController` over the materialized-session registry (`live_sessions`):
//! the `deleteSession` ordering of `AgentController` and `setResourceId` for the visibility
//! route. A deleted session's thread ends its runs (`live_runs`), parked ones included.

use std::collections::HashSet;
use std::future::Future;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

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
    deleting: HashSet<String>,
}

/// The sessions this process has materialized, with the controller operations on them.
pub struct NativeLiveSessions<S, H> {
    inner: Mutex<Inner<S>>,
    runs: Arc<LiveRunRegistry>,
    host: H,
}

impl<S: LiveSession, H: SessionHost<S>> NativeLiveSessions<S, H> {
    pub fn new(host: H, runs: Arc<LiveRunRegistry>) -> Self {
        Self {
            inner: Mutex::new(Inner {
                sessions: LiveSessions::new(),
                deleting: HashSet::new(),
            }),
            runs,
            host,
        }
    }

    /// Track a session materialized at `now_ms`.
    pub fn track(&self, session: S, now_ms: u64) {
        self.lock().sessions.track(session, now_ms);
    }

    fn lock(&self) -> MutexGuard<'_, Inner<S>> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl<S, H> LiveSessionController for NativeLiveSessions<S, H>
where
    S: LiveSession + Send,
    H: SessionHost<S> + Send,
{
    fn live_session_exists(&self, session_id: &str) -> bool {
        self.lock().sessions.session(session_id).is_some()
    }

    /// Absent sessions, and sessions already being deleted, are a no-op, as `deleteSession`
    /// returns false for them. The lock is never held across the lock release.
    async fn delete_session(&self, session_id: &str) -> Result<(), String> {
        let thread_id = {
            let mut guard = self.lock();
            let Inner { sessions, deleting } = &mut *guard;
            if deleting.contains(session_id) {
                return Ok(());
            }
            let Some(session) = sessions.session_mut(session_id) else {
                return Ok(());
            };
            self.host.abort_local(session);
            deleting.insert(session_id.to_owned());
            session.thread_id().map(str::to_owned)
        };
        let released = match &thread_id {
            Some(thread_id) => self.host.clear_and_release_lock(thread_id).await,
            None => Ok(()),
        };
        if let Some(thread_id) = &thread_id {
            self.runs.finish_thread(thread_id);
        }
        let mut guard = self.lock();
        let Inner { sessions, deleting } = &mut *guard;
        deleting.remove(session_id);
        if let Some(session) = sessions.untrack(session_id) {
            self.host.session_deleted(&session);
        }
        released
    }

    async fn set_resource_id(&self, session_id: &str, resource_id: &str) -> Result<(), String> {
        let mut guard = self.lock();
        let session = guard
            .sessions
            .session_mut(session_id)
            .ok_or_else(|| format!("no live session {session_id}"))?;
        self.host.set_resource_id(session, resource_id);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::pin::pin;
    use std::task::{Context, Poll, Waker};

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
        fn thread_id(&self) -> Option<&str> {
            self.thread.as_deref()
        }
        fn project_id(&self) -> Option<&str> {
            None
        }
        fn pending_suspensions(&self) -> Vec<PendingSuspension> {
            Vec::new()
        }
    }

    #[derive(Default)]
    struct FakeHost {
        log: Mutex<Vec<String>>,
        release_error: Option<String>,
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
            std::future::ready(self.release_error.clone().map_or(Ok(()), Err))
        }
        fn set_resource_id(&self, session: &mut FakeSession, resource_id: &str) {
            session.resource = resource_id.to_owned();
        }
        fn session_deleted(&self, session: &FakeSession) {
            self.record(format!("deleted:{}", session.id));
        }
    }

    fn block_on<F: Future>(future: F) -> F::Output {
        let mut future = pin!(future);
        let mut cx = Context::from_waker(Waker::noop());
        loop {
            if let Poll::Ready(output) = future.as_mut().poll(&mut cx) {
                return output;
            }
        }
    }

    fn controller(
        release_error: Option<&str>,
        runs: Arc<LiveRunRegistry>,
    ) -> NativeLiveSessions<FakeSession, FakeHost> {
        let host = FakeHost {
            log: Mutex::default(),
            release_error: release_error.map(str::to_owned),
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

    #[test]
    fn delete_aborts_releases_then_untracks_and_notifies() {
        let controller = controller(None, Arc::new(LiveRunRegistry::default()));
        assert!(controller.live_session_exists("s1"));
        assert_eq!(block_on(controller.delete_session("s1")), Ok(()));
        assert!(!controller.live_session_exists("s1"));
        assert_eq!(log(&controller), ["abort:s1", "release:t1", "deleted:s1"]);
    }

    #[test]
    fn failed_release_still_untracks_and_notifies() {
        let controller = controller(Some("lock busy"), Arc::new(LiveRunRegistry::default()));
        assert_eq!(
            block_on(controller.delete_session("s1")),
            Err("lock busy".to_owned())
        );
        assert!(!controller.live_session_exists("s1"));
        assert_eq!(log(&controller), ["abort:s1", "release:t1", "deleted:s1"]);
    }

    #[test]
    fn delete_ends_parked_runs_on_the_session_thread() {
        let runs = Arc::new(LiveRunRegistry::default());
        let controller = controller(None, Arc::clone(&runs));
        let mut run = runs.begin_run("t1", "run-1", true);
        run.agent_end(true);
        drop(run);
        assert_eq!(block_on(controller.delete_session("s1")), Ok(()));
        assert!(!runs.any_blocking_run(&["t1".to_owned()]));
    }

    #[test]
    fn deleting_an_absent_session_touches_nothing() {
        let controller = controller(None, Arc::new(LiveRunRegistry::default()));
        assert_eq!(block_on(controller.delete_session("missing")), Ok(()));
        assert!(controller.live_session_exists("s1"));
        assert!(log(&controller).is_empty());
    }

    #[test]
    fn set_resource_id_updates_the_tracked_session() {
        let controller = controller(None, Arc::new(LiveRunRegistry::default()));
        assert_eq!(block_on(controller.set_resource_id("s1", "r9")), Ok(()));
        let guard = controller.lock();
        assert_eq!(
            guard.sessions.session("s1").map(|s| s.resource.as_str()),
            Some("r9")
        );
    }

    #[test]
    fn set_resource_id_on_absent_session_is_an_error() {
        let controller = controller(None, Arc::new(LiveRunRegistry::default()));
        assert!(block_on(controller.set_resource_id("missing", "r9")).is_err());
    }
}
