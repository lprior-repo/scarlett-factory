use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlockingRun {
    pub run_id: String,
    pub suspended: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Run {
    thread_id: String,
    blocking: bool,
    suspended: bool,
    token: u64,
}

#[derive(Debug, Default)]
pub struct LiveRunRegistry {
    runs: Mutex<HashMap<String, Run>>,
    reservations: AtomicU64,
    tokens: AtomicU64,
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
                token,
            },
        );
        token
    }

    pub fn mark_suspended(&self, run_id: &str) {
        if let Some(run) = self.runs().get_mut(run_id) {
            run.suspended = true;
        }
    }

    fn mark_suspended_if(&self, run_id: &str, token: u64) {
        if let Some(run) = self.runs().get_mut(run_id).filter(|run| run.token == token) {
            run.suspended = true;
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
                token: self.tokens.fetch_add(1, Ordering::Relaxed),
            },
        );
        Ok(Reservation {
            registry: Arc::clone(self),
            run_id,
        })
    }

    pub fn finish_run(&self, run_id: &str) {
        self.runs().remove(run_id);
    }

    fn finish_run_if(&self, run_id: &str, token: u64) {
        let mut runs = self.runs();
        if runs.get(run_id).is_some_and(|run| run.token == token) {
            runs.remove(run_id);
        }
    }

    pub fn finish_thread(&self, thread_id: &str) {
        self.runs().retain(|_, run| run.thread_id != thread_id);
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

    fn runs(&self) -> MutexGuard<'_, HashMap<String, Run>> {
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

fn blocking_run_in(runs: &HashMap<String, Run>, thread_id: &str) -> Option<BlockingRun> {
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

    fn ids(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| (*value).to_owned()).collect()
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
}
