//! Port of the in-process run check of `AgentController.listActiveThreadRuns` (the guard
//! of `source-control-sessions.js` before a visibility change) and the live-session ops the
//! visibility route performs on the controller: `getSession`, `deleteSession` and
//! `setResourceId`.
use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard, PoisonError};

#[derive(Debug, Clone, PartialEq, Eq)]
struct Run {
    thread_id: String,
    blocking: bool,
}

/// The runs executing in this process, keyed by run id.
#[derive(Debug, Default)]
pub struct LiveRunRegistry {
    runs: Mutex<HashMap<String, Run>>,
}

impl LiveRunRegistry {
    /// `agent_start`: the run `run_id` is executing on `thread_id`.
    pub fn register_run(&self, thread_id: &str, run_id: &str, blocking: bool) {
        self.runs().insert(
            run_id.to_owned(),
            Run {
                thread_id: thread_id.to_owned(),
                blocking,
            },
        );
    }

    /// `agent_end` or abort: the run `run_id` is no longer executing.
    pub fn finish_run(&self, run_id: &str) {
        self.runs().remove(run_id);
    }

    /// Whether any run on one of `thread_ids` is blocking. The visibility guard uses this.
    pub fn any_blocking_run(&self, thread_ids: &[String]) -> bool {
        self.runs()
            .values()
            .any(|run| run.blocking && thread_ids.contains(&run.thread_id))
    }

    /// The threads with a blocking run, in no particular order.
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

/// The controller operations the visibility route needs on a materialized session. The
/// native runtime implements this; the lock is never held across an await.
pub trait LiveSessionController: Sync {
    /// `controller.getSession(sessionId)` is defined.
    fn live_session_exists(&self, session_id: &str) -> bool;
    /// `controller.deleteSession({ sessionId })`.
    fn delete_session(&self, session_id: &str) -> impl Future<Output = Result<(), String>> + Send;
    /// `live.setResourceId({ resourceId })`.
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
}
