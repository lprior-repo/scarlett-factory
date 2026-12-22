use super::{Effects, poll};
use scarlett_core::contracts::factory_dispatch_cycle::MaintenanceLane;
use scarlett_runtime::dispatcher::serve::MaintenanceHandler;
use std::future::Future;
use std::sync::Arc;
use tokio::sync::Mutex;

use scarlett_runtime::dispatcher::effects::SystemClock;
use scarlett_runtime::fleet_metrics::{has_events_before_in_tx, prune_before_in_tx};
use scarlett_runtime::pg::fleet::recover_expired;
use scarlett_runtime::pg::work_item_funding::hold_dead_lease_tickets;

const METRICS_RETENTION_MS: i64 = 7 * 24 * 60 * 60 * 1_000;
const METRICS_RETENTION_BATCH: u32 = 10_000;
const METRICS_RETENTION_INTERVAL_MS: i64 = 5 * 60 * 1_000;
const METRICS_HOUR_MS: i64 = 60 * 60 * 1_000;
const FLEET_RECOVERY_BATCH: u16 = 128;
const FLEET_RECOVERY_INTERVAL_MS: i64 = 5 * 60 * 1_000;
const FUNDING_RECOVERY_BATCH: u16 = 128;
const FUNDING_RECOVERY_INTERVAL_MS: i64 = 60 * 1_000;

#[derive(Default)]
struct RetentionProgress {
    completed_cutoff_ms: Option<i64>,
    last_batch_ms: Option<i64>,
}

#[derive(Default)]
struct RecoveryProgress {
    last_recovery_ms: Option<i64>,
}

#[derive(Clone)]
pub(super) struct Maintenance {
    effects: Effects,
    approval_cursor: Arc<Mutex<Option<String>>>,
    route_scan: Arc<Mutex<super::super::factory_intake_route_again_worker::RouteScan>>,
    metrics_retention: Arc<Mutex<RetentionProgress>>,
    fleet_recovery: Arc<Mutex<RecoveryProgress>>,
    funding_recovery: Arc<Mutex<RecoveryProgress>>,
}

impl Maintenance {
    pub(super) fn new(effects: Effects) -> Self {
        Self {
            effects,
            approval_cursor: std::sync::Arc::new(Mutex::new(None)),
            route_scan: std::sync::Arc::new(Mutex::new(
                super::super::factory_intake_route_again_worker::RouteScan::default(),
            )),
            metrics_retention: Arc::new(Mutex::new(RetentionProgress::default())),
            fleet_recovery: Arc::new(Mutex::new(RecoveryProgress::default())),
            funding_recovery: Arc::new(Mutex::new(RecoveryProgress::default())),
        }
    }
}

impl Maintenance {
    async fn recover_expired_fleet_if_due(&self) -> Result<(), String> {
        if self.effects.storage.fleet_config.is_none() {
            return Ok(());
        }
        let now_ms = SystemClock::now_ms();
        if now_ms <= 0 {
            return Ok(());
        }
        let mut progress = self.fleet_recovery.lock().await;
        if progress.last_recovery_ms.is_some_and(|last| {
            now_ms.saturating_sub(last) < FLEET_RECOVERY_INTERVAL_MS
        }) {
            return Ok(());
        }
        let recovered = recover_expired(
            &self.effects.storage.pool,
            "public",
            FLEET_RECOVERY_BATCH,
        )
        .await
        .map_err(|error| error.to_string())?;
        progress.last_recovery_ms = Some(now_ms);
        if recovered > 0 {
            tracing::info!(recovered, "Expired fleet reservations recovered");
        }
        Ok(())
    }
}

impl Maintenance {
    /// Not gated on fleet configuration: ordinary funded dispatch holds
    /// tickets too.
    async fn hold_dead_funding_if_due(&self) -> Result<(), String> {
        let now_ms = SystemClock::now_ms();
        let mut progress = self.funding_recovery.lock().await;
        if progress.last_recovery_ms.is_some_and(|last| {
            now_ms.saturating_sub(last) < FUNDING_RECOVERY_INTERVAL_MS
        }) {
            return Ok(());
        }
        let held = hold_dead_lease_tickets(&self.effects.storage.pool, FUNDING_RECOVERY_BATCH)
            .await
            .map_err(|error| error.to_string())?;
        // A full batch may leave more behind; continue on the next step.
        if held < u64::from(FUNDING_RECOVERY_BATCH) {
            progress.last_recovery_ms = Some(now_ms);
        }
        if held > 0 {
            tracing::warn!(held, "Provider call charges left by dead leases need reconciliation");
        }
        Ok(())
    }
}

impl Maintenance {
    async fn prune_metrics_if_due(&self) -> Result<(), String> {
        if self.effects.storage.fleet_config.is_none() {
            return Ok(());
        }
        let now_ms = SystemClock::now_ms();
        if now_ms <= 0 {
            return Ok(());
        }
        let cutoff_ms = now_ms
            .checked_sub(METRICS_RETENTION_MS)
            .unwrap_or(0)
            .div_euclid(METRICS_HOUR_MS)
            .checked_mul(METRICS_HOUR_MS)
            .ok_or_else(|| "fleet metrics retention cutoff overflow".to_owned())?;
        let mut progress = self.metrics_retention.lock().await;
        if progress.completed_cutoff_ms.is_some_and(|last| last >= cutoff_ms)
            || progress.last_batch_ms.is_some_and(|last| {
                now_ms.saturating_sub(last) < METRICS_RETENTION_INTERVAL_MS
            })
        {
            return Ok(());
        }
        let mut tx = self.effects.storage.pool.begin().await.map_err(|error| error.to_string())?;
        let pruned = prune_before_in_tx(&mut tx, "public", cutoff_ms, METRICS_RETENTION_BATCH)
            .await
            .map_err(|error| error.to_string())?;
        let remains = has_events_before_in_tx(&mut tx, "public", cutoff_ms)
            .await
            .map_err(|error| error.to_string())?;
        tx.commit().await.map_err(|error| error.to_string())?;
        progress.last_batch_ms = Some(now_ms);
        if !remains && pruned < u64::from(METRICS_RETENTION_BATCH) {
            progress.completed_cutoff_ms = Some(cutoff_ms);
        }
        Ok(())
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
                    let completed = super::super::factory_stage_message::step(
                        &self.effects.storage.pool,
                        &self.effects.feed,
                    )
                    .await?;
                    self.hold_dead_funding_if_due().await?;
                    self.recover_expired_fleet_if_due().await?;
                    self.prune_metrics_if_due().await?;
                    Ok(completed)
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
