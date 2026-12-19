use std::collections::HashMap;
use std::future::Future;

use scarlett_core::contracts::factory_dispatch_cycle::{
    MAINTENANCE_LANES, MaintenanceLane, MaintenancePlan,
};
use tokio::task::{Id, JoinError, JoinSet};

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
            let abort = self
                .tasks
                .spawn(async move { (lane, task.step(lane).await) });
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

pub(super) const MAINTENANCE_WARNING: &str = "[Factory] maintenance task failed";

#[cfg(test)]
mod tests {
    use std::future::Future;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    use tokio::sync::Notify;
    use tokio::time::timeout;

    use super::{MaintenanceHandler, MaintenanceTasks, ReapOutcome};
    use scarlett_core::contracts::factory_dispatch_cycle::MaintenanceLane;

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
}
