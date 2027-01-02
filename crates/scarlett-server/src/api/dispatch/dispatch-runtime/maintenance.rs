use super::{Effects, poll};
use scarlett_core::contracts::factory_dispatch_cycle::MaintenanceLane;
use scarlett_runtime::dispatcher::serve::MaintenanceHandler;
use std::future::Future;
use std::sync::Arc;
use tokio::sync::Mutex;

use scarlett_runtime::dispatcher::effects::SystemClock;
use scarlett_runtime::fleet_metrics::{has_events_before_in_tx, prune_before_in_tx};
use scarlett_runtime::pg::fleet::recover_expired;
use scarlett_runtime::pg::work_item_funding::{hold_dead_lease_tickets, release_ended_attempts};
use scarlett_runtime::providers::{RequestCosts, funded_controller::settle_unpriced_calls};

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

#[derive(Default)]
struct AgedProgress {
    last_recovery_ms: Option<i64>,
    cursor: Option<(String, String)>,
}

#[derive(Clone)]
pub(super) struct Maintenance {
    effects: Effects,
    approval_cursor: Arc<Mutex<Option<String>>>,
    route_scan: Arc<Mutex<super::super::intake_route_again_worker::RouteScan>>,
    metrics_retention: Arc<Mutex<RetentionProgress>>,
    fleet_recovery: Arc<Mutex<RecoveryProgress>>,
    funding_recovery: Arc<Mutex<RecoveryProgress>>,
    aged_sweep: Arc<Mutex<AgedProgress>>,
    improvement_sweep: Arc<Mutex<RecoveryProgress>>,
    request_costs: Option<RequestCosts>,
    cost_lookup: Arc<Mutex<()>>,
}

impl Maintenance {
    pub(super) fn new(effects: Effects) -> Self {
        Self {
            request_costs: effects.runtime.turns.request_costs(),
            cost_lookup: Arc::default(),
            effects,
            approval_cursor: std::sync::Arc::new(Mutex::new(None)),
            route_scan: std::sync::Arc::new(Mutex::new(
                super::super::intake_route_again_worker::RouteScan::default(),
            )),
            metrics_retention: Arc::new(Mutex::new(RetentionProgress::default())),
            fleet_recovery: Arc::new(Mutex::new(RecoveryProgress::default())),
            funding_recovery: Arc::new(Mutex::new(RecoveryProgress::default())),
            aged_sweep: Arc::new(Mutex::new(AgedProgress::default())),
            improvement_sweep: Arc::new(Mutex::new(RecoveryProgress::default())),
        }
    }
}

impl Maintenance {
    async fn create_improvements_if_due(&self) -> Result<(), String> {
        let now = SystemClock::now_ms();
        let mut progress = self.improvement_sweep.lock().await;
        if progress.last_recovery_ms.is_some_and(|last| now.saturating_sub(last) < 3_600_000) { return Ok(()) }
        let path = std::env::var_os(scarlett_runtime::goals::GOALS_FILE_ENV);
        let projects: Vec<(String, String)> = sqlx::query_as("SELECT org_id,id::text FROM projects ORDER BY org_id,id LIMIT 1000")
            .fetch_all(&self.effects.storage.pool).await.map_err(|error| error.to_string())?;
        for (org, project) in projects {
            if let Some((_, route)) = self.effects.storage.fleet_config.as_ref()
                .and_then(|config| config.route_for_role(&project, "work"))
                .and_then(|route| route.route_for_model_tier(scarlett_core::fleet::ModelTier::Smart))
            {
                let model = format!("{}/{}", route.identity().provider(), route.identity().model());
                if let Err(error) = scarlett_runtime::pg::station_skills::replay_next(&self.effects.storage.pool, &org, &project, &model).await {
                    tracing::warn!(%project, %error, "station replay not settled");
                }
            }
            scarlett_runtime::daily::monthly_learning::close_month(&self.effects.storage.pool, &org, &project, chrono::Utc::now().date_naive()).await.map_err(|error| error.to_string())?;
            let report = scarlett_runtime::daily::report(&self.effects.storage.pool, path.as_deref().map(std::path::Path::new), &org, &project, None, (chrono::Utc::now(), &chrono::Local)).await.map_err(|error| error.to_string())?;
            if let Some(constraint) = &report.weekly_constraint && let Some(week) = constraint.weeks.first() {
                let objective = report.goals.first().map(|goal| goal.id.as_str());
                scarlett_runtime::daily::improvement_work::create_for_week(&self.effects.storage.pool, &org, &project, &constraint.board, &constraint.phase, week.from, week.to, objective).await.map_err(|error| error.to_string())?;
            }
        }
        progress.last_recovery_ms = Some(now);
        Ok(())
    }
}

impl Maintenance {
    async fn sweep_aged_if_due(&self) -> Result<(), String> {
        let Some(path) = std::env::var_os(scarlett_runtime::goals::GOALS_FILE_ENV) else { return Ok(()) };
        let now = SystemClock::now_ms();
        let mut progress = self.aged_sweep.lock().await;
        if progress.last_recovery_ms.is_some_and(|last| now.saturating_sub(last) < 60_000) { return Ok(()) }
        let (org_cursor, project_cursor) = progress.cursor.as_ref().map_or(("", ""), |(org, project)| (org.as_str(), project.as_str()));
        let projects: Vec<(String, String)> = sqlx::query_as("SELECT org_id,id::text FROM projects WHERE (org_id,id::text)>($1,$2) ORDER BY org_id,id::text LIMIT 32")
            .bind(org_cursor).bind(project_cursor).fetch_all(&self.effects.storage.pool).await.map_err(|error| error.to_string())?;
        if projects.is_empty() {
            progress.cursor = None;
            progress.last_recovery_ms = Some(now);
            return Ok(());
        }
        for (org, project) in projects {
            let planner = self.effects.storage.fleet_config.as_ref()
                .and_then(|config| config.route_for_role(&project, "work"))
                .and_then(|route| route.route_for_model_tier(scarlett_core::fleet::ModelTier::Smart))
                .map(|(_, route)| format!("{}/{}", route.identity().provider(), route.identity().model()));
            scarlett_runtime::goals::hypothesis_work::sweep_with_planner(&self.effects.storage.pool, std::path::Path::new(&path), &org, &project, planner.as_deref()).await.map_err(|error| error.to_string())?;
            let changed = scarlett_runtime::goals::sweep_aged(&self.effects.storage.pool, std::path::Path::new(&path), &org, &project).await.map_err(|error| error.to_string())?;
            if changed >= 100 { break; }
            progress.cursor = Some((org, project));
        }
        Ok(())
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
        if progress
            .last_recovery_ms
            .is_some_and(|last| now_ms.saturating_sub(last) < FLEET_RECOVERY_INTERVAL_MS)
        {
            return Ok(());
        }
        let recovered = recover_expired(&self.effects.storage.pool, "public", FLEET_RECOVERY_BATCH)
            .await
            .map_err(|error| error.to_string())?;
        progress.last_recovery_ms = Some(now_ms);
        if recovered > 0 {
            tracing::info!(recovered, "Expired fleet reservations recovered");
        }
        if let Some(config) = self.effects.storage.fleet_config.as_deref() {
            let refresh = scarlett_runtime::pg::fleet::scheduler::refresh(&self.effects.storage.pool, config);
            if !matches!(tokio::time::timeout(std::time::Duration::from_secs(2), refresh).await, Ok(Ok(()))) {
                tracing::warn!("Worker advertisement refresh incomplete; using dispatch-time samples");
            }
        }
        Ok(())
    }
}

impl Maintenance {
    /// Holds the charges of dead leases and returns grants that ended attempts
    /// still reserve. Not gated on fleet configuration: ordinary funded dispatch holds
    /// tickets too.
    async fn recover_funding_if_due(&self) -> Result<(), String> {
        let now_ms = SystemClock::now_ms();
        let mut progress = self.funding_recovery.lock().await;
        if progress
            .last_recovery_ms
            .is_some_and(|last| now_ms.saturating_sub(last) < FUNDING_RECOVERY_INTERVAL_MS)
        {
            return Ok(());
        }
        let held = hold_dead_lease_tickets(&self.effects.storage.pool, FUNDING_RECOVERY_BATCH)
            .await
            .map_err(|error| error.to_string())?;
        let released = release_ended_attempts(&self.effects.storage.pool, FUNDING_RECOVERY_BATCH)
            .await
            .map_err(|error| error.to_string())?;
        if released > 0 {
            tracing::info!(
                released,
                "Unused grants of ended attempts returned to their work items"
            );
        }
        // A full batch may leave more behind; continue on the next step.
        if held.max(released) < u64::from(FUNDING_RECOVERY_BATCH) {
            progress.last_recovery_ms = Some(now_ms);
        }
        if held > 0 {
            tracing::warn!(
                held,
                "Provider calls left by dead leases will be settled automatically"
            );
        }
        self.look_up_costs();
        Ok(())
    }

    fn look_up_costs(&self) {
        let Ok(running) = Arc::clone(&self.cost_lookup).try_lock_owned() else {
            return;
        };
        let costs = self.request_costs.clone();
        let pool = self.effects.storage.pool.clone();
        let stop = crate::queue_workers::QUEUE.stopping();
        crate::queue_workers::QUEUE.track("provider cost settlement", async move {
            let result = tokio::select! {
                biased;
                () = stop.cancelled() => return,
                result = settle_unpriced_calls(&pool, costs.as_ref()) => result,
            };
            match result {
                Ok(0) => {}
                Ok(settled) => tracing::info!(settled, "Provider calls settled after they ended"),
                Err(error) => tracing::error!(%error, "Provider call costs could not be looked up"),
            }
            drop(running);
        });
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
        if progress
            .completed_cutoff_ms
            .is_some_and(|last| last >= cutoff_ms)
            || progress
                .last_batch_ms
                .is_some_and(|last| now_ms.saturating_sub(last) < METRICS_RETENTION_INTERVAL_MS)
        {
            return Ok(());
        }
        let mut tx = self
            .effects
            .storage
            .pool
            .begin()
            .await
            .map_err(|error| error.to_string())?;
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
            MaintenanceLane::GitlabAuthoring => self.effects.storage.gitlab.is_some()
                || self.effects.storage.integrations.contains(&"gitlab"),
        }
    }

    #[allow(clippy::manual_async_fn, reason = "the trait promises a Send future")]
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
                    let completed = super::super::stage_message::step(
                        &self.effects.storage.pool,
                        &self.effects.feed,
                    )
                    .await?;
                    // One failing task must not stop the others.
                    let funding = self.recover_funding_if_due().await;
                    let fleet = self.recover_expired_fleet_if_due().await;
                    let metrics = self.prune_metrics_if_due().await;
                    let aged = self.sweep_aged_if_due().await;
                    let improvements = self.create_improvements_if_due().await;
                    funding.and(fleet).and(metrics).and(aged).and(improvements)?;
                    Ok(completed)
                }
                MaintenanceLane::RouteAgain => {
                    if self.effects.storage.dispatch_pause.refresh().await {
                        return Ok(0);
                    }
                    let mut scan = self.route_scan.lock().await;
                    super::super::intake_route_again_worker::step(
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
                                super::super::route_dispatch_supervisor::PumpOutcome::Settled
                            ))
                        })
                        .map_err(|error| error.to_string())
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::super::agent_controller::test_support::storage_at;
    use super::super::{Feed, Runtime};
    use super::*;
    use replay_db_rs::{ReplayDb, ToolPaths};
    use tokio::sync::watch;

    /// Two starts of one work item, each with a 100 micro-USD grant and a held
    /// 60 micro-USD call: one that ended and one whose lease is live.
    const SEED: &str = "
        INSERT INTO factory_pending_starts (id, org_id, factory_project_id, binding_id, kickoff_key,
            message, status, attempts, claim_generation, available_at, lease_owner, lease_expires_at,
            created_at, updated_at)
        VALUES ('00000000-0000-4000-8000-000000000001', 'local', 'project', 'b1', 'ended', 'm', 'sent',
                1, 1, now(), NULL, NULL, now(), now()),
               ('00000000-0000-4000-8000-000000000002', 'local', 'project', 'b2', 'live', 'm', 'leased',
                1, 1, now(), 'owner', now() + interval '10 minutes', now(), now());
        INSERT INTO factory_work_item_funding (org_id, factory_project_id, work_item_id, limit_microusd,
            reserved_microusd) VALUES ('local', 'project', 'item', 200, 200);
        INSERT INTO factory_work_item_funding_reservations (pending_start_id, org_id, factory_project_id,
            work_item_id, work_item_generation, attempt_ordinal, lease_owner, claim_generation,
            granted_microusd, remaining_microusd)
        SELECT id, 'local', 'project', 'item', 1, 1, 'owner', 1, 100, 40 FROM factory_pending_starts;
        INSERT INTO factory_work_item_funding_tickets (ticket_id, pending_start_id, org_id,
            factory_project_id, work_item_id, work_item_generation, attempt_ordinal, lease_owner,
            claim_generation, call_number, provider, model, scope, reserved_microusd)
        SELECT gen_random_uuid(), id, 'local', 'project', 'item', 1, 1, 'owner', 1, 1, 'p', 'm', 's', 60
        FROM factory_pending_starts;";

    async fn funding(pool: &sqlx::PgPool) -> Result<(Vec<String>, i64), sqlx::Error> {
        let tickets = sqlx::query_scalar(
            "SELECT status FROM factory_work_item_funding_tickets ORDER BY pending_start_id",
        )
        .fetch_all(pool)
        .await?;
        let reserved =
            sqlx::query_scalar("SELECT reserved_microusd FROM factory_work_item_funding")
                .fetch_one(pool)
                .await?;
        Ok((tickets, reserved))
    }

    #[tokio::test]
    async fn stage_message_lane_recovers_funding_without_fleet_and_then_waits()
    -> Result<(), Box<dyn std::error::Error>> {
        let database = ReplayDb::start(ToolPaths::from_path()?).await?;
        let storage = storage_at(&database.url());
        let pool = storage.pool.clone();
        crate::fresh_schema::ensure_public_schema(&mut *pool.acquire().await?).await?;
        sqlx::raw_sql(SEED).execute(&pool).await?;
        assert!(storage.fleet_config.is_none());
        let (_, shutdown) = watch::channel(false);
        let maintenance = Maintenance::new(Effects {
            runtime: Runtime::new(pool.clone(), shutdown),
            storage,
            feed: Arc::new(Feed::default()),
            owner: "test".to_owned(),
        });

        maintenance.step(MaintenanceLane::StageMessage).await?;
        let recovered = (vec!["unknown".to_owned(), "held".to_owned()], 160);
        assert_eq!(funding(&pool).await?, recovered);

        // The live lease dies too, but the next pass is not due yet.
        sqlx::query(
            "UPDATE factory_pending_starts SET lease_expires_at = now() - interval '1 second'",
        )
        .execute(&pool)
        .await?;
        maintenance.step(MaintenanceLane::StageMessage).await?;
        assert_eq!(funding(&pool).await?, recovered);
        maintenance.funding_recovery.lock().await.last_recovery_ms = Some(0);
        maintenance.step(MaintenanceLane::StageMessage).await?;
        assert_eq!(funding(&pool).await?, (vec!["unknown".to_owned(); 2], 160));
        Ok(())
    }
}
