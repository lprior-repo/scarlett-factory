use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlockingRun {
    pub run_id: String,
    pub suspended: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveRunSnapshot {
    pub run_id: String,
    pub thread_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveRunsSnapshot {
    pub runs: Vec<ActiveRunSnapshot>,
    pub truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Run {
    thread_id: String,
    blocking: bool,
    suspended: bool,
    started: bool,
    token: u64,
}

const ACTIVE_RUN_SNAPSHOT_LIMIT: usize = 100;

#[derive(Debug, Default)]
pub struct LiveRunRegistry {
    runs: Mutex<BTreeMap<String, Run>>,
    reservations: AtomicU64,
    tokens: AtomicU64,
    released: tokio::sync::Notify,
}

impl LiveRunRegistry {
    pub fn register_run(&self, thread_id: &str, run_id: &str, blocking: bool) {
        self.insert_run(thread_id, run_id, blocking);
    }

    fn insert_run(&self, thread_id: &str, run_id: &str, blocking: bool) -> u64 {
        let token = self.tokens.fetch_add(1, Ordering::Relaxed);
        self.runs().insert(
            run_id.to_owned(),
            Run {
                thread_id: thread_id.to_owned(),
                blocking,
                suspended: false,
                started: true,
                token,
            },
        );
        token
    }

    pub fn mark_suspended(&self, run_id: &str) {
        let changed = if let Some(run) = self.runs().get_mut(run_id) {
            let changed = !run.suspended;
            run.suspended = true;
            changed
        } else {
            false
        };
        if changed {
            self.released.notify_waiters();
        }
    }

    fn mark_suspended_if(&self, run_id: &str, token: u64) {
        if let Some(run) = self.runs().get_mut(run_id).filter(|run| run.token == token) {
            run.suspended = true;
            self.released.notify_waiters();
        }
    }

    pub fn blocking_run_on(&self, thread_id: &str) -> Option<BlockingRun> {
        blocking_run_in(&self.runs(), thread_id)
    }

    pub fn reserve(self: &Arc<Self>, thread_id: &str) -> Result<Reservation, BlockingRun> {
        let mut runs = self.runs();
        if let Some(blocking) = blocking_run_in(&runs, thread_id) {
            return Err(blocking);
        }
        let run_id = format!(
            "pending:{}",
            self.reservations.fetch_add(1, Ordering::Relaxed)
        );
        runs.insert(
            run_id.clone(),
            Run {
                thread_id: thread_id.to_owned(),
                blocking: true,
                suspended: false,
                started: false,
                token: self.tokens.fetch_add(1, Ordering::Relaxed),
            },
        );
        Ok(Reservation {
            registry: Arc::clone(self),
            run_id,
        })
    }

    pub fn admission_changed(&self) -> impl Future<Output = ()> + '_ {
        let mut notified = Box::pin(self.released.notified());
        notified.as_mut().enable();
        notified
    }

    pub fn notify_admission_changed(&self) {
        self.released.notify_waiters();
    }

    pub async fn wait_for_idle(&self, thread_id: &str) {
        self.wait_for_registry_change_while(|| self.blocking_run_on(thread_id).is_some())
            .await;
    }

    pub async fn wait_for_quiescent(&self, thread_id: &str) {
        self.wait_for_registry_change_while(|| {
            self.runs()
                .values()
                .any(|run| run.thread_id == thread_id && run.blocking && !run.suspended)
        })
        .await;
    }

    async fn wait_for_registry_change_while(&self, mut should_wait: impl FnMut() -> bool) {
        loop {
            let released = self.released.notified();
            tokio::pin!(released);
            released.as_mut().enable();
            if !should_wait() {
                return;
            }
            released.await;
        }
    }

    pub fn finish_run(&self, run_id: &str) {
        if self.runs().remove(run_id).is_some_and(|run| run.blocking) {
            self.released.notify_waiters();
        }
    }

    fn finish_run_if(&self, run_id: &str, token: u64) {
        let mut runs = self.runs();
        if runs.get(run_id).is_some_and(|run| run.token == token)
            && runs.remove(run_id).is_some_and(|run| run.blocking)
        {
            self.released.notify_waiters();
        }
    }

    pub fn finish_thread(&self, thread_id: &str) {
        self.runs().retain(|_, run| run.thread_id != thread_id);
        self.released.notify_waiters();
    }

    pub fn begin_run(self: &Arc<Self>, thread_id: &str, run_id: &str, blocking: bool) -> RunGuard {
        let token = self.insert_run(thread_id, run_id, blocking);
        RunGuard {
            registry: Arc::clone(self),
            run_id: run_id.to_owned(),
            token,
            parked: false,
        }
    }

    pub fn any_blocking_run(&self, thread_ids: &[String]) -> bool {
        self.runs()
            .values()
            .any(|run| run.blocking && thread_ids.contains(&run.thread_id))
    }

    pub fn active_thread_ids(&self) -> Vec<String> {
        let mut ids: Vec<String> = self
            .runs()
            .values()
            .filter(|run| run.blocking)
            .map(|run| run.thread_id.clone())
            .collect();
        ids.sort();
        ids.dedup();
        ids
    }

    pub fn active_runs(&self) -> ActiveRunsSnapshot {
        let runs_guard = self.runs();
        let mut active_runs = runs_guard
            .iter()
            .filter(|(_, run)| run.blocking && run.started);
        let runs = active_runs
            .by_ref()
            .take(ACTIVE_RUN_SNAPSHOT_LIMIT)
            .map(|(run_id, run)| ActiveRunSnapshot {
                run_id: run_id.clone(),
                thread_id: run.thread_id.clone(),
            })
            .collect();
        ActiveRunsSnapshot {
            runs,
            truncated: active_runs.next().is_some(),
        }
    }

    fn runs(&self) -> MutexGuard<'_, BTreeMap<String, Run>> {
        self.runs.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[derive(Debug)]
pub struct Reservation {
    registry: Arc<LiveRunRegistry>,
    run_id: String,
}

impl Drop for Reservation {
    fn drop(&mut self) {
        self.registry.finish_run(&self.run_id);
    }
}

fn blocking_run_in(runs: &BTreeMap<String, Run>, thread_id: &str) -> Option<BlockingRun> {
    runs.iter()
        .filter(|(_, run)| run.blocking && run.thread_id == thread_id)
        .min_by(|(a, _), (b, _)| a.cmp(b))
        .map(|(run_id, run)| BlockingRun {
            run_id: run_id.clone(),
            suspended: run.suspended,
        })
}

#[derive(Debug)]
pub struct RunGuard {
    registry: Arc<LiveRunRegistry>,
    run_id: String,
    token: u64,
    parked: bool,
}

impl RunGuard {
    pub fn agent_end(&mut self, suspended: bool) {
        self.parked = suspended;
        if suspended {
            self.registry.mark_suspended_if(&self.run_id, self.token);
        } else {
            self.registry.finish_run_if(&self.run_id, self.token);
        }
    }
}

impl Drop for RunGuard {
    fn drop(&mut self) {
        if !self.parked {
            self.registry.finish_run_if(&self.run_id, self.token);
        }
    }
}

pub trait LiveSessionController: Sync {
    fn live_session_exists(&self, session_id: &str) -> bool;
    fn delete_session(&self, session_id: &str) -> impl Future<Output = Result<(), String>> + Send;
    fn set_resource_id(
        &self,
        session_id: &str,
        resource_id: &str,
    ) -> impl Future<Output = Result<(), String>> + Send;
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn ids(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| (*value).to_owned()).collect()
    }

    #[tokio::test]
    async fn admission_changed_registers_before_the_notification() {
        let registry = LiveRunRegistry::default();
        let changed = registry.admission_changed();

        registry.notify_admission_changed();

        tokio::time::timeout(Duration::from_secs(1), changed)
            .await
            .expect("notification after future creation must not be lost");
    }

    #[tokio::test]
    async fn wait_for_idle_wakes_when_blocking_run_finishes() {
        let registry = LiveRunRegistry::default();
        registry.register_run("thread-a", "run-1", true);
        let mut transitioned = false;

        tokio::time::timeout(
            Duration::from_secs(1),
            registry.wait_for_registry_change_while(|| {
                let blocked = registry.blocking_run_on("thread-a").is_some();
                if blocked && !transitioned {
                    transitioned = true;
                    registry.finish_run("run-1");
                }
                blocked
            }),
        )
        .await
        .expect("idle waiter should wake after run completion");
    }

    #[tokio::test]
    async fn wait_for_quiescent_wakes_when_blocking_run_suspends() {
        let registry = LiveRunRegistry::default();
        let registry = Arc::new(registry);
        let _run = registry.begin_run("thread-a", "run-1", true);
        let mut transitioned = false;

        tokio::time::timeout(
            Duration::from_secs(1),
            registry.wait_for_registry_change_while(|| {
                let active = registry
                    .runs()
                    .values()
                    .any(|run| run.thread_id == "thread-a" && run.blocking && !run.suspended);
                if active && !transitioned {
                    transitioned = true;
                    registry.mark_suspended("run-1");
                }
                active
            }),
        )
        .await
        .expect("quiescent waiter should wake after run suspension");
    }

    #[test]
    fn stale_guard_does_not_end_a_reregistered_run() {
        let registry = Arc::new(LiveRunRegistry::default());
        let stale = registry.begin_run("thread-a", "run-1", true);
        let current = registry.begin_run("thread-a", "run-1", true);
        drop(stale);
        assert!(registry.any_blocking_run(&ids(&["thread-a"])));
        drop(current);
        assert!(!registry.any_blocking_run(&ids(&["thread-a"])));
    }

    #[test]
    fn blocking_run_on_listed_thread_is_active() {
        let registry = LiveRunRegistry::default();
        registry.register_run("thread-a", "run-1", true);
        assert!(registry.any_blocking_run(&ids(&["thread-b", "thread-a"])));
    }

    #[test]
    fn run_without_binding_row_still_blocks() {
        let registry = LiveRunRegistry::default();
        registry.register_run("session-own", "run-9", true);
        assert!(registry.any_blocking_run(&ids(&["session-own"])));
    }

    #[test]
    fn non_blocking_run_does_not_block() {
        let registry = LiveRunRegistry::default();
        registry.register_run("thread-a", "run-1", false);
        assert!(!registry.any_blocking_run(&ids(&["thread-a"])));
        assert!(registry.active_thread_ids().is_empty());
        assert!(registry.active_runs().runs.is_empty());
    }

    #[test]
    fn finished_run_no_longer_blocks() {
        let registry = LiveRunRegistry::default();
        registry.register_run("thread-a", "run-1", true);
        registry.finish_run("run-1");
        assert!(!registry.any_blocking_run(&ids(&["thread-a"])));
    }

    #[test]
    fn other_thread_does_not_block() {
        let registry = LiveRunRegistry::default();
        registry.register_run("thread-a", "run-1", true);
        assert!(!registry.any_blocking_run(&ids(&["thread-b"])));
    }

    #[test]
    fn suspended_run_keeps_blocking_until_finished() {
        let registry = Arc::new(LiveRunRegistry::default());
        let mut run = registry.begin_run("thread-a", "run-1", true);
        run.agent_end(true);
        drop(run);
        assert!(registry.any_blocking_run(&ids(&["thread-a"])));
        registry.finish_run("run-1");
        assert!(!registry.any_blocking_run(&ids(&["thread-a"])));
    }

    #[test]
    fn dropped_unparked_run_stops_blocking() {
        let registry = Arc::new(LiveRunRegistry::default());
        drop(registry.begin_run("thread-a", "run-1", true));
        assert!(!registry.any_blocking_run(&ids(&["thread-a"])));
    }

    #[test]
    fn finish_thread_ends_parked_runs() {
        let registry = Arc::new(LiveRunRegistry::default());
        let mut run = registry.begin_run("thread-a", "run-1", true);
        run.agent_end(true);
        drop(run);
        registry.finish_thread("thread-a");
        assert!(!registry.any_blocking_run(&ids(&["thread-a"])));
    }

    #[test]
    fn active_run_snapshot_tracks_start_through_settlement() {
        let registry = Arc::new(LiveRunRegistry::default());
        let reservation = registry.reserve("thread-a").expect("thread is available");
        assert!(registry.active_runs().runs.is_empty());

        let mut run = registry.begin_run("thread-a", "run-1", true);
        drop(reservation);
        assert_eq!(
            registry.active_runs(),
            ActiveRunsSnapshot {
                runs: vec![ActiveRunSnapshot {
                    run_id: "run-1".to_owned(),
                    thread_id: "thread-a".to_owned(),
                }],
                truncated: false,
            }
        );

        run.agent_end(false);
        assert!(registry.active_runs().runs.is_empty());
    }

    #[test]
    fn active_run_snapshot_is_stably_ordered_and_bounded() {
        let registry = LiveRunRegistry::default();
        for index in (0..ACTIVE_RUN_SNAPSHOT_LIMIT).rev() {
            registry.register_run("thread-a", &format!("run-{index:03}"), true);
        }

        let full_snapshot = registry.active_runs();
        assert_eq!(full_snapshot.runs.len(), ACTIVE_RUN_SNAPSHOT_LIMIT);
        assert!(!full_snapshot.truncated);

        registry.register_run(
            "thread-a",
            &format!("run-{ACTIVE_RUN_SNAPSHOT_LIMIT:03}"),
            true,
        );
        let snapshot = registry.active_runs();
        assert_eq!(snapshot.runs.len(), ACTIVE_RUN_SNAPSHOT_LIMIT);
        assert!(snapshot.truncated);
        assert_eq!(
            snapshot.runs.first().map(|run| run.run_id.as_str()),
            Some("run-000")
        );
        assert_eq!(
            snapshot.runs.last().map(|run| run.run_id.as_str()),
            Some("run-099")
        );
    }
}
