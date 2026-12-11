
use std::sync::Arc;

use factory_live_sessions::live_runs::{LiveRunRegistry, RunGuard as RegistryRun};
use mastra_harness::run::{RunGuard, RunLifecycle};

pub struct LiveRuns(pub Arc<LiveRunRegistry>);

pub struct LiveRun(RegistryRun);

impl RunLifecycle for LiveRuns {
    type Guard = LiveRun;

    fn begin_run(&self, thread: &str, run_id: &str) -> LiveRun {
        LiveRun(self.0.begin_run(thread, run_id, true))
    }
}

impl RunGuard for LiveRun {
    fn agent_end(&mut self, suspended: bool) {
        self.0.agent_end(suspended);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn registry_with(thread: &str) -> (LiveRuns, Vec<String>) {
        (
            LiveRuns(Arc::new(LiveRunRegistry::default())),
            vec![thread.to_owned()],
        )
    }

    #[test]
    fn a_begun_turn_blocks_its_thread_until_dropped() {
        let (runs, thread) = registry_with("thread-1");
        let guard = runs.begin_run("thread-1", "run-1");
        assert!(runs.0.any_blocking_run(&thread));
        drop(guard);
        assert!(!runs.0.any_blocking_run(&thread));
    }

    #[test]
    fn a_completed_turn_stops_blocking_at_agent_end() {
        let (runs, thread) = registry_with("thread-1");
        let mut guard = runs.begin_run("thread-1", "run-1");
        guard.agent_end(false);
        assert!(!runs.0.any_blocking_run(&thread));
    }

    #[test]
    fn a_suspended_turn_keeps_blocking_after_its_guard_drops() {
        let (runs, thread) = registry_with("thread-1");
        let mut guard = runs.begin_run("thread-1", "run-1");
        guard.agent_end(true);
        drop(guard);
        assert!(runs.0.any_blocking_run(&thread));
        runs.0.finish_run("run-1");
        assert!(!runs.0.any_blocking_run(&thread));
    }
}
