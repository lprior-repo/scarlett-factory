use super::{Effects, poll};
use scarlett_core::contracts::factory_dispatch_cycle::MaintenanceLane;
use scarlett_runtime::dispatcher::serve::MaintenanceHandler;
use std::future::Future;
use std::sync::Arc;
use tokio::sync::Mutex;

#[derive(Clone)]
pub(super) struct Maintenance {
    effects: Effects,
    approval_cursor: Arc<Mutex<Option<String>>>,
    route_scan: Arc<Mutex<super::super::factory_intake_route_again_worker::RouteScan>>,
}

impl Maintenance {
    pub(super) fn new(effects: Effects) -> Self {
        Self {
            effects,
            approval_cursor: std::sync::Arc::new(Mutex::new(None)),
            route_scan: std::sync::Arc::new(Mutex::new(
                super::super::factory_intake_route_again_worker::RouteScan::default(),
            )),
        }
    }
}

impl MaintenanceHandler for Maintenance {
    fn enabled(&self, lane: MaintenanceLane) -> bool {
        match lane {
            MaintenanceLane::Approval
            | MaintenanceLane::StageMessage
            | MaintenanceLane::RouteAgain => true,
            MaintenanceLane::GitlabAuthoring => self.effects.storage.gitlab.is_some(),
        }
    }

    fn step(&self, lane: MaintenanceLane) -> impl Future<Output = Result<u64, String>> + Send {
        async move {
            match lane {
                MaintenanceLane::Approval => {
                    let mut cursor = self.approval_cursor.lock().await;
                    poll(
                        &self.effects.storage.pool,
                        &self.effects.feed,
                        &mut cursor,
                        self.effects.runtime.turns.enabled(),
                    )
                    .await
                    .map_err(|error| {
                        tracing::error!(%error, "Factory approval check failed");
                        error.to_string()
                    })
                }
                MaintenanceLane::StageMessage => {
                    super::super::factory_stage_message::step(
                        &self.effects.storage.pool,
                        &self.effects.feed,
                    )
                    .await
                }
                MaintenanceLane::RouteAgain => {
                    let mut scan = self.route_scan.lock().await;
                    super::super::factory_intake_route_again_worker::step(
                        &self.effects.storage.pool,
                        &self.effects.feed,
                        &mut scan,
                    )
                    .await
                }
                MaintenanceLane::GitlabAuthoring => {
                    if !self.enabled(lane) {
                        return Ok(0);
                    }
                    self.effects
                        .poll_authoring()
                        .await
                        .map(|outcome| {
                            u64::from(matches!(
                                outcome,
                                super::super::factory_route_dispatch_supervisor::PumpOutcome::Settled
                            ))
                        })
                        .map_err(|error| error.to_string())
                }
            }
        }
    }
}
