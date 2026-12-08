//! Native `LiveSessionController` over the materialized-session registry (`live_sessions`):
//! the `deleteSession` ordering of `AgentController` and `setResourceId` for the visibility
//! route. A deleted session's thread ends its runs (`live_runs`), parked ones included.

use std::collections::HashMap;
use std::future::Future;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use tokio::sync::watch;

use crate::live_runs::{BoxFuture, LiveRunRegistry, LiveSessionController};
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

/// A session whose deletion has started. It has already left the registry; `done` fires once
/// the deletion has finished.
struct Deletion<S> {
    session: S,
    done: watch::Sender<bool>,
}

/// The materialized sessions and the deletions in progress. The session registry and the
/// controller share one, so a session is tracked in exactly one place.
pub struct LiveStore<S> {
    pub sessions: LiveSessions<S>,
    /// Deletions in progress, by session id and generation.
    deleting: HashMap<(String, u64), Deletion<S>>,
}

pub type SharedLiveStore<S> = Arc<Mutex<LiveStore<S>>>;

impl<S: LiveSession> Default for LiveStore<S> {
    fn default() -> Self {
        Self {
            sessions: LiveSessions::new(),
            deleting: HashMap::new(),
        }
    }
}

impl<S> LiveStore<S> {
    /// The deletions in progress for `session_id`, each signalled once its deletion has finished.
    pub fn deletions(&self, session_id: &str) -> Vec<watch::Receiver<bool>> {
        self.deleting
            .iter()
            .filter(|((id, _), _)| id == session_id)
            .map(|(_, deletion)| deletion.done.subscribe())
            .collect()
    }
}

/// What `set_resource_id` does once the registry lock is released.
enum ResourceStep {
    /// No session is tracked under the id, but deletions of it are in progress: wait for all.
    Wait(Vec<watch::Receiver<bool>>),
    /// Release the thread lock of the tracked generation, then change its identity. Deletions
    /// of the id still in progress are awaited first, as `setResourceId` awaits the id's
    /// deletion promise before it inspects the tracked session.
    Release {
        generation: u64,
        thread_id: Option<String>,
        deletions: Vec<watch::Receiver<bool>>,
    },
}

/// The sessions this process has materialized, with the controller operations on them.
pub struct NativeLiveSessions<S, H> {
    store: SharedLiveStore<S>,
    runs: Arc<LiveRunRegistry>,
    host: Arc<H>,
}

impl<S: LiveSession, H: SessionHost<S>> NativeLiveSessions<S, H> {
    pub fn new(host: H, runs: Arc<LiveRunRegistry>, store: SharedLiveStore<S>) -> Self {
        Self {
            store,
            runs,
            host: Arc::new(host),
        }
    }

    /// Track a session materialized at `now_ms`.
    pub fn track(&self, session: S, now_ms: u64) {
        self.lock().sessions.track(session, now_ms);
    }

    fn lock(&self) -> MutexGuard<'_, LiveStore<S>> {
        self.store.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The lock-only part of `set_resource_id`, kept sync so no guard crosses an await.
    fn begin_resource_change(&self, session_id: &str) -> Result<ResourceStep, String> {
        let guard = self.lock();
        let deletions: Vec<_> = guard
            .deleting
            .iter()
            .filter(|((id, _), _)| id == session_id)
            .map(|(_, deletion)| deletion.done.subscribe())
            .collect();
        match (
            guard.sessions.session(session_id),
            guard.sessions.generation(session_id),
        ) {
            (Some(session), Some(generation)) => Ok(ResourceStep::Release {
                generation,
                thread_id: session.thread_id(),
                deletions,
            }),
            _ if deletions.is_empty() => Err(format!("no live session {session_id}")),
            _ => Ok(ResourceStep::Wait(deletions)),
        }
    }

    /// The identity change once the thread lock is released. A replacement or deletion that
    /// began during the release has taken the session's place, so the change is dropped.
    fn finish_resource_change(
        &self,
        session_id: &str,
        generation: u64,
        resource_id: &str,
    ) -> Result<(), String> {
        let mut guard = self.lock();
        let LiveStore { sessions, deleting } = &mut *guard;
        if sessions.generation(session_id) == Some(generation) {
            if let Some(session) = sessions.session_mut(session_id) {
                self.host.set_resource_id(session, resource_id);
            }
            return Ok(());
        }
        let taken = sessions.generation(session_id).is_some()
            || deleting.keys().any(|(id, _)| id == session_id);
        if taken {
            Ok(())
        } else {
            Err(format!("no live session {session_id}"))
        }
    }
}

impl<S, H> LiveSessionController for NativeLiveSessions<S, H>
where
    S: LiveSession + Send + 'static,
    H: SessionHost<S> + Send + Sync + 'static,
{
    fn live_session_exists(&self, session_id: &str) -> bool {
        let guard = self.lock();
        guard.sessions.session(session_id).is_some()
            || guard.deleting.keys().any(|(id, _)| id == session_id)
    }

    fn active_thread_ids(&self) -> Vec<String> {
        self.runs.active_thread_ids()
    }

    /// The deletion runs on a spawned task, so a caller that stops waiting leaves it to finish,
    /// as `deleteSession`'s own promise does. Absent sessions are a no-op. The session leaves
    /// the registry before the thread lock is released, and its deleted notification always
    /// fires, even when a replacement has been tracked under the same id meanwhile.
    fn delete_session<'a>(&'a self, session_id: &'a str) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async move {
            let (thread_id, key) = {
                let mut guard = self.lock();
                let Some(generation) = guard.sessions.generation(session_id) else {
                    return Ok(());
                };
                let Some(mut session) = guard.sessions.untrack_generation(session_id, generation)
                else {
                    return Ok(());
                };
                self.host.abort_local(&mut session);
                let thread_id = session.thread_id();
                let key = (session_id.to_owned(), generation);
                let done = watch::channel(false).0;
                guard
                    .deleting
                    .insert(key.clone(), Deletion { session, done });
                (thread_id, key)
            };
            let store = Arc::clone(&self.store);
            let runs = Arc::clone(&self.runs);
            let host = Arc::clone(&self.host);
            let deletion = tokio::spawn(async move {
                let released = match &thread_id {
                    Some(thread_id) => host.clear_and_release_lock(thread_id).await,
                    None => Ok(()),
                };
                if let Some(thread_id) = &thread_id {
                    runs.finish_thread(thread_id);
                }
                let mut guard = store.lock().unwrap_or_else(PoisonError::into_inner);
                // The entry stays registered until the notification has fired, so a setter that
                // subscribes meanwhile still waits for the deletion as a whole.
                if let Some(deletion) = guard.deleting.get(&key) {
                    host.session_deleted(&deletion.session);
                }
                if let Some(Deletion { done, .. }) = guard.deleting.remove(&key) {
                    done.send_replace(true);
                }
                released
            });
            deletion.await.map_err(|error| error.to_string())?
        })
    }

    /// `setResourceId` awaits the deletions in progress for the id, then rechecks the tracked
    /// generation: a replacement tracked meanwhile takes the change. Otherwise the thread lock
    /// is released first (a release failure is ignored), and only then does the identity of
    /// the tracked generation change.
    fn set_resource_id<'a>(
        &'a self,
        session_id: &'a str,
        resource_id: &'a str,
    ) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async move {
            let mut awaited = false;
            loop {
                match self.begin_resource_change(session_id) {
                    Err(_) if awaited => return Ok(()),
                    Err(error) => return Err(error),
                    Ok(ResourceStep::Wait(deletions)) => {
                        wait_all(deletions).await;
                        awaited = true;
                    }
                    Ok(ResourceStep::Release { deletions, .. }) if !deletions.is_empty() => {
                        wait_all(deletions).await;
                        awaited = true;
                    }
                    Ok(ResourceStep::Release {
                        generation,
                        thread_id,
                        ..
                    }) => {
                        if let Some(thread_id) = &thread_id {
                            let _ = self.host.clear_and_release_lock(thread_id).await;
                        }
                        return self.finish_resource_change(session_id, generation, resource_id);
                    }
                }
            }
        })
    }
}

/// Awaits each deletion's done signal. A deletion's sender is never dropped before it fires.
pub async fn wait_all(deletions: Vec<watch::Receiver<bool>>) {
    for mut deletion in deletions {
        let _ = deletion.wait_for(|done| *done).await;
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
        let controller = NativeLiveSessions::new(host, runs, Arc::default());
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
        let controller =
            NativeLiveSessions::new(host, Arc::new(LiveRunRegistry::default()), Arc::default());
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
            let mut inner = controller.lock();
            if let Some(session) = inner.sessions.untrack("s1") {
                let done = tokio::sync::watch::channel(false).0;
                inner
                    .deleting
                    .insert(("s1".to_owned(), 0), Deletion { session, done });
            }
            drop(inner);
            gate.proceed.notify_one();
        };
        let (result, ()) = tokio::join!(change, deletion_begins);
        assert_eq!(result, Ok(()));
        let resource = controller
            .lock()
            .deleting
            .get(&("s1".to_owned(), 0))
            .map(|deletion| deletion.session.resource.clone());
        assert_eq!(resource, Some("r0".to_owned()));
    }

    #[tokio::test]
    async fn a_replacement_tracked_during_the_release_survives_the_deletion() {
        let gate = Arc::new(Gate::default());
        let host = FakeHost {
            gate: Some(gate.clone()),
            ..FakeHost::default()
        };
        let controller =
            NativeLiveSessions::new(host, Arc::new(LiveRunRegistry::default()), Arc::default());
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
        assert!(log(&controller).contains(&"deleted:s1".to_owned()));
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
