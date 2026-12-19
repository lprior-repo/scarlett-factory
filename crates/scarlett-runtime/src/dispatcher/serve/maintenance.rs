use std::collections::HashMap;
use std::future::Future;
use std::time::Duration;

use scarlett_core::contracts::factory_dispatch_cycle::{
    MAINTENANCE_LANES, MaintenanceLane, MaintenancePlan,
};
use scarlett_core::contracts::factory_dispatch_policy::LEASE_MS;
use tokio::task::{Id, JoinError, JoinSet};
use tokio::time::timeout;

pub trait MaintenanceHandler: Clone + Send + Sync + 'static {
    fn enabled(&self, lane: MaintenanceLane) -> bool;

    fn step(&self, lane: MaintenanceLane) -> impl Future<Output = Result<u64, String>> + Send;
}

pub(super) type JoinedMaintenance =
    Option<Result<(Id, (MaintenanceLane, Result<u64, String>)), JoinError>>;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct ReapOutcome {
    pub progress: bool,
    pub unresolved: usize,
}

pub(super) struct MaintenanceTasks {
    pub tasks: JoinSet<(MaintenanceLane, Result<u64, String>)>,
    plan: MaintenancePlan,
    lanes: HashMap<Id, MaintenanceLane>,
}

impl MaintenanceTasks {
    pub fn new() -> Self {
        Self {
            tasks: JoinSet::new(),
            plan: MaintenancePlan::default(),
            lanes: HashMap::with_capacity(MAINTENANCE_LANES.len()),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.tasks.is_empty()
    }

    pub fn any_enabled<H: MaintenanceHandler>(&self, handler: &H) -> bool {
        MAINTENANCE_LANES
            .into_iter()
            .any(|lane| handler.enabled(lane))
    }

    pub fn wake(&mut self) {
        self.plan.wake();
    }
    pub fn finish_unreaped(&mut self, now_ms: i64) {
        for (_, lane) in self.lanes.drain() {
            self.plan.finish(lane, now_ms, false);
        }
    }

    pub fn spawn_due<H: MaintenanceHandler>(&mut self, handler: &H, now_ms: i64) {
        for lane in MAINTENANCE_LANES {
            if !handler.enabled(lane) || !self.plan.claim(lane, now_ms) {
                continue;
            }
            let task = handler.clone();
            // A step that never returns would pin its lane claim forever and
            // starve every later attempt; bound each cancel-safe attempt so reap
            // fails the lane and the plan retries it after the poll interval.
            let budget = step_budget(lane);
            let abort = self.tasks.spawn(async move {
                let result = match budget {
                    Some(budget) => match timeout(budget, task.step(lane)).await {
                        Ok(result) => result,
                        Err(_) => Err(format!("step exceeded {}ms budget", budget.as_millis())),
                    },
                    None => task.step(lane).await,
                };
                (lane, result)
            });
            self.lanes.insert(abort.id(), lane);
        }
    }

    pub fn reap(&mut self, joined: JoinedMaintenance, now_ms: i64) -> ReapOutcome {
        let mut outcome = ReapOutcome::default();
        match joined {
            Some(Ok((id, (lane, result)))) => {
                self.lanes.remove(&id);
                match result {
                    Ok(count) => {
                        outcome.progress = count > 0;
                        self.plan.finish(lane, now_ms, outcome.progress);
                    }
                    Err(error) => {
                        eprintln!("{MAINTENANCE_WARNING} {lane:?}: {error}");
                        self.plan.finish(lane, now_ms, false);
                        outcome.unresolved += 1;
                    }
                }
            }
            Some(Err(error)) => {
                let lane = self.lanes.remove(&error.id());
                if let Some(lane) = lane {
                    self.plan.finish(lane, now_ms, false);
                    eprintln!("{MAINTENANCE_WARNING} {lane:?}: {error}");
                } else {
                    eprintln!("{MAINTENANCE_WARNING}: {error}");
                }
                outcome.unresolved += 1;
            }
            None => {}
        }
        outcome
    }
}

const STEP_BUDGET_MS: i64 = LEASE_MS;
const STEP_BUDGET: Duration = Duration::from_millis(STEP_BUDGET_MS as u64);

/// Cancellation policy per lane. Dropping a step future mid-await is only allowed
/// where all of its work is one database transaction that nothing else follows (a
/// dropped transaction rolls back and the next scan finds the work again).
fn step_budget(lane: MaintenanceLane) -> Option<Duration> {
    match lane {
        // Approval claims and stage-message settlement each run inside a single
        // transaction; there is no work after the commit to lose.
        MaintenanceLane::Approval | MaintenanceLane::StageMessage => Some(STEP_BUDGET),
        // Route-again filing commits and only then writes the board invalidation
        // and the stage-moved audit event. The queue entry is already completed, so
        // a cancel in that window loses the audit write for good.
        MaintenanceLane::RouteAgain => None,
        // GitLab authoring commits the rule-message delivery and only then runs the
        // model reply outside any transaction. A cancel after that commit loses the
        // answer for good: a replay sees the delivery as done and skips it.
        MaintenanceLane::GitlabAuthoring => None,
    }
}

pub(super) const MAINTENANCE_WARNING: &str = "[Factory] maintenance task failed";

#[cfg(test)]
mod tests {
    use std::future::Future;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    use tokio::sync::Notify;
    use tokio::time::timeout;

    use super::{MaintenanceHandler, MaintenanceTasks, ReapOutcome, STEP_BUDGET_MS};
    use scarlett_core::contracts::factory_dispatch_cycle::MaintenanceLane;
    use scarlett_core::contracts::factory_dispatch_policy::POLL_MS;

    #[derive(Clone)]
    struct PanicOnceHandler {
        calls: Arc<AtomicUsize>,
        started: Arc<Notify>,
        release_first: Arc<Notify>,
    }

    impl MaintenanceHandler for PanicOnceHandler {
        fn enabled(&self, lane: MaintenanceLane) -> bool {
            lane == MaintenanceLane::RouteAgain
        }

        fn step(&self, _lane: MaintenanceLane) -> impl Future<Output = Result<u64, String>> + Send {
            let call = self.calls.fetch_add(1, Ordering::SeqCst);
            let started = self.started.clone();
            let release_first = self.release_first.clone();
            async move {
                started.notify_one();
                if call == 0 {
                    release_first.notified().await;
                    panic!("first maintenance attempt panics");
                }
                Ok(1)
            }
        }
    }

    #[tokio::test]
    async fn panicked_lane_recovers_without_overlapping_attempts() {
        let handler = PanicOnceHandler {
            calls: Arc::new(AtomicUsize::new(0)),
            started: Arc::new(Notify::new()),
            release_first: Arc::new(Notify::new()),
        };
        let mut maintenance = MaintenanceTasks::new();
        let now_ms = 100;

        maintenance.spawn_due(&handler, now_ms);
        timeout(Duration::from_secs(1), handler.started.notified())
            .await
            .expect("first maintenance attempt started");
        maintenance.spawn_due(&handler, now_ms);
        assert_eq!(maintenance.tasks.len(), 1);
        assert_eq!(handler.calls.load(Ordering::SeqCst), 1);

        handler.release_first.notify_one();
        let panicked = timeout(
            Duration::from_secs(1),
            maintenance.tasks.join_next_with_id(),
        )
        .await
        .expect("panicked attempt was joined");
        assert!(matches!(&panicked, Some(Err(error)) if error.is_panic()));
        assert_eq!(
            maintenance.reap(panicked, now_ms),
            ReapOutcome {
                progress: false,
                unresolved: 1,
            }
        );

        maintenance.wake();
        maintenance.spawn_due(&handler, now_ms);
        maintenance.spawn_due(&handler, now_ms);
        timeout(Duration::from_secs(1), handler.started.notified())
            .await
            .expect("recovered maintenance attempt started");
        assert_eq!(handler.calls.load(Ordering::SeqCst), 2);

        let recovered = timeout(
            Duration::from_secs(1),
            maintenance.tasks.join_next_with_id(),
        )
        .await
        .expect("recovered attempt was joined");
        assert!(matches!(
            &recovered,
            Some(Ok((_, (MaintenanceLane::RouteAgain, Ok(1)))))
        ));
        assert_eq!(
            maintenance.reap(recovered, now_ms),
            ReapOutcome {
                progress: true,
                unresolved: 0,
            }
        );
        assert!(maintenance.is_empty());
    }

    #[derive(Clone)]
    struct HungStepHandler {
        attempts: Arc<AtomicUsize>,
        started: Arc<Notify>,
    }

    impl MaintenanceHandler for HungStepHandler {
        fn enabled(&self, lane: MaintenanceLane) -> bool {
            lane == MaintenanceLane::StageMessage
        }

        fn step(&self, _lane: MaintenanceLane) -> impl Future<Output = Result<u64, String>> + Send {
            let attempts = self.attempts.clone();
            let started = self.started.clone();
            async move {
                attempts.fetch_add(1, Ordering::SeqCst);
                started.notify_one();
                tokio::time::sleep(Duration::from_secs(3600)).await;
                Ok(0)
            }
        }
    }

    #[derive(Clone)]
    struct SlowPostCommitHandler {
        lane: MaintenanceLane,
        attempts: Arc<AtomicUsize>,
        started: Arc<Notify>,
    }

    impl MaintenanceHandler for SlowPostCommitHandler {
        fn enabled(&self, lane: MaintenanceLane) -> bool {
            lane == self.lane
        }

        fn step(&self, _lane: MaintenanceLane) -> impl Future<Output = Result<u64, String>> + Send {
            let attempts = self.attempts.clone();
            let started = self.started.clone();
            async move {
                attempts.fetch_add(1, Ordering::SeqCst);
                started.notify_one();
                // Longer than the cancel-safe budget: post-commit work.
                tokio::time::sleep(Duration::from_millis(STEP_BUDGET_MS as u64 * 2)).await;
                Ok(1)
            }
        }
    }

    #[tokio::test(start_paused = true)]
    async fn lanes_with_post_commit_effects_are_never_cancelled_by_the_step_budget() {
        for lane in [
            MaintenanceLane::RouteAgain,
            MaintenanceLane::GitlabAuthoring,
        ] {
            let attempts = Arc::new(AtomicUsize::new(0));
            let handler = SlowPostCommitHandler {
                lane,
                attempts: attempts.clone(),
                started: Arc::new(Notify::new()),
            };
            let mut maintenance = MaintenanceTasks::new();
            let now_ms = 100;

            maintenance.spawn_due(&handler, now_ms);
            timeout(Duration::from_secs(1), handler.started.notified())
                .await
                .expect("post-commit maintenance attempt started");
            tokio::time::advance(Duration::from_millis(STEP_BUDGET_MS as u64 + 1)).await;
            assert!(
                maintenance.tasks.try_join_next_with_id().is_none(),
                "{lane:?}: an attempt past the budget must still be running, not cancelled"
            );
            maintenance.spawn_due(&handler, now_ms + STEP_BUDGET_MS + 1);
            assert_eq!(
                attempts.load(Ordering::SeqCst),
                1,
                "{lane:?}: no overlapping attempt"
            );

            tokio::time::advance(Duration::from_millis(STEP_BUDGET_MS as u64)).await;
            let joined = timeout(
                Duration::from_secs(1),
                maintenance.tasks.join_next_with_id(),
            )
            .await
            .expect("slow attempt completed on its own");
            assert_eq!(
                maintenance.reap(joined, now_ms + 2 * STEP_BUDGET_MS + 1),
                ReapOutcome {
                    progress: true,
                    unresolved: 0,
                },
                "{lane:?}"
            );
        }
    }

    #[tokio::test(start_paused = true)]
    async fn hung_step_times_out_and_frees_its_lane_for_retry() {
        let attempts = Arc::new(AtomicUsize::new(0));
        let started = Arc::new(Notify::new());
        let handler = HungStepHandler {
            attempts: attempts.clone(),
            started,
        };
        let mut maintenance = MaintenanceTasks::new();
        let now_ms = 100;

        maintenance.spawn_due(&handler, now_ms);
        timeout(Duration::from_secs(1), handler.started.notified())
            .await
            .expect("hung maintenance attempt started");
        assert_eq!(attempts.load(Ordering::SeqCst), 1);
        maintenance.spawn_due(&handler, now_ms);
        assert_eq!(
            attempts.load(Ordering::SeqCst),
            1,
            "the claimed lane must not overlap attempts"
        );

        tokio::time::advance(Duration::from_millis(STEP_BUDGET_MS as u64 + 1)).await;
        let joined = timeout(
            Duration::from_secs(1),
            maintenance.tasks.join_next_with_id(),
        )
        .await
        .expect("timed-out attempt was joined");
        assert_eq!(
            maintenance.reap(joined, now_ms + STEP_BUDGET_MS + 1),
            ReapOutcome {
                progress: false,
                unresolved: 1,
            }
        );
        assert!(maintenance.is_empty());

        let retry_ms = now_ms + STEP_BUDGET_MS + 1 + POLL_MS;
        maintenance.spawn_due(&handler, retry_ms - 1);
        assert!(maintenance.is_empty(), "not due yet: no attempt was queued");
        assert_eq!(attempts.load(Ordering::SeqCst), 1, "not due yet");
        maintenance.spawn_due(&handler, retry_ms);
        timeout(Duration::from_secs(1), handler.started.notified())
            .await
            .expect("retried maintenance attempt started");
        assert_eq!(
            attempts.load(Ordering::SeqCst),
            2,
            "lane retried after its step timed out"
        );
    }
}
