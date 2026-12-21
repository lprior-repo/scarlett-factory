#[path = "pg/support/factory_schema.rs"]
mod factory_schema;

use scarlett_core::fleet::{FleetPolicy, ModelTier, ResourceBudget, ResourceCharge};
use scarlett_runtime::pg::fleet::{
    ensure_fleet_schema_in, get_reservation, observe_provider_running, promote, reconcile,
    recover_expired, reserve, summary, FleetReservation, ObservedWorker, PromotionOutcome,
    ReconcileRequest, ReserveOutcome,
    ReserveRequest, ReservationState, TerminalOutcome,
};
use sqlx::{postgres::PgPoolOptions, PgPool};
use std::error::Error;

type TestResult = Result<(), Box<dyn Error>>;

const LEASE_MS: i64 = 30_000;

fn policy() -> Result<FleetPolicy, scarlett_core::fleet::FleetError> {
    FleetPolicy::new(8, 99, ResourceBudget::UNLIMITED)
}

fn request<'a>(reservation_id: &'a str, work_id: &'a str, owner_id: &'a str) -> ReserveRequest<'a> {
    ReserveRequest {
        reservation_id,
        work_id,
        owner_id,
        repo_id: "repo-census",
        role: "builder",
        provider: "ai-deals",
        model: "auto",
        effort: None,
        model_tier: ModelTier::Auto,
        resources: ResourceCharge::ZERO,
        reserved_slots: 1,
        lease_ms: LEASE_MS,
    }
}

fn observed_worker(worker_id: &str, work_id: &str, owner_id: &str, run_id: &str) -> ObservedWorker {
    ObservedWorker {
        worker_id: worker_id.to_owned(),
        provider_run_id: Some(run_id.to_owned()),
        work_id: Some(work_id.to_owned()),
        owner_id: owner_id.to_owned(),
        repo_id: "repo-census".to_owned(),
        role: "builder".to_owned(),
        model_tier: ModelTier::Auto,
        resources: ResourceCharge::ZERO,
    }
}

async fn start_worker(
    pool: &PgPool,
    schema: &str,
    reservation_id: &str,
    work_id: &str,
    owner_id: &str,
    worker_id: &str,
    run_id: &str,
) -> Result<FleetReservation, Box<dyn Error>> {
    let reservation = match reserve(pool, schema, request(reservation_id, work_id, owner_id)).await? {
        ReserveOutcome::Granted(reservation) => reservation,
        outcome => return Err(format!("expected worker reservation, got {outcome:?}").into()),
    };
    match promote(pool, schema, &reservation.fence, worker_id, run_id).await? {
        PromotionOutcome::Promoted(running) => Ok(running),
        outcome => Err(format!("expected worker promotion, got {outcome:?}").into()),
    }
}

async fn independent_pool() -> Result<PgPool, Box<dyn Error>> {
    let url = factory_schema::disposable_test_url()?;
    Ok(PgPoolOptions::new().max_connections(2).connect(&url).await?)
}

async fn database_now_ms(pool: &PgPool) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar("SELECT (EXTRACT(EPOCH FROM clock_timestamp()) * 1000)::bigint")
        .fetch_one(pool)
        .await
}

#[tokio::test]
#[ignore = "requires SCARLETT_PARITY_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn independent_replicas_observe_multiple_workers_without_retiring_missing_heartbeat_peers(
) -> TestResult {
    let (pool_a, schema) = factory_schema::fresh_factory_pool("fleetcensusreplica").await?;
    let pool_b = match independent_pool().await {
        Ok(pool) => pool,
        Err(error) => {
            let cleanup = factory_schema::drop_factory_schema(pool_a, &schema).await;
            cleanup?;
            return Err(error);
        }
    };
    let result: TestResult = async {
        ensure_fleet_schema_in(&pool_a, &schema, policy()?).await?;
        let first = start_worker(
            &pool_a,
            &schema,
            "replica-reservation-a",
            "replica-work-a",
            "replica-owner-a",
            "replica-worker-a",
            "replica-run-a",
        )
        .await?;
        let second = start_worker(
            &pool_b,
            &schema,
            "replica-reservation-b",
            "replica-work-b",
            "replica-owner-b",
            "replica-worker-b",
            "replica-run-b",
        )
        .await?;

        assert!(observe_provider_running(
            &pool_a,
            &schema,
            &first.fence,
            "replica-worker-a",
            "replica-run-a",
            LEASE_MS,
        )
        .await?);
        assert!(observe_provider_running(
            &pool_b,
            &schema,
            &second.fence,
            "replica-worker-b",
            "replica-run-b",
            LEASE_MS,
        )
        .await?);
        let now = database_now_ms(&pool_b).await?;
        let status = summary(&pool_b, &schema, now, 60_000).await?;
        assert!(!status.observation_complete, "heartbeats alone are not a complete census");
        assert_eq!(status.actual_running, 0, "incomplete census has no authoritative count");
        assert_eq!(status.drift, 0, "incomplete census has no authoritative drift");
        let census = [
            observed_worker("replica-worker-a", "replica-work-a", "replica-owner-a", "replica-run-a"),
            observed_worker("replica-worker-b", "replica-work-b", "replica-owner-b", "replica-run-b"),
        ];
        assert!(reconcile(
            &pool_b,
            &schema,
            ReconcileRequest {
                observation_id: "replica-complete-census",
                observed_at_ms: now,
                complete: true,
                workers: &census,
            },
        )
        .await?
        .accepted);
        let status = summary(&pool_b, &schema, database_now_ms(&pool_b).await?, 60_000).await?;
        assert!(status.observation_complete);
        assert_eq!(status.actual_running, 2, "complete provider census lists both workers");
        assert_eq!(status.ledger_running, 2);
        let stale_at = database_now_ms(&pool_b).await? - 30_001;
        sqlx::query(&format!(
            "UPDATE {schema}.scarlett_fleet_observations SET observed_at_ms=$1 WHERE observation_id='replica-complete-census'"
        ))
        .bind(stale_at)
        .execute(&pool_b)
        .await?;
        sqlx::query(&format!(
            "UPDATE {schema}.scarlett_fleet_observation_runs SET observed_at_ms=$1 WHERE observation_id='replica-complete-census'"
        ))
        .bind(stale_at)
        .execute(&pool_b)
        .await?;
        sqlx::query(&format!(
            "UPDATE {schema}.fleet_state SET observed_at_ms=$1 WHERE singleton_id=TRUE"
        ))
        .bind(stale_at)
        .execute(&pool_b)
        .await?;
        let stale = summary(&pool_b, &schema, database_now_ms(&pool_b).await?, 60_000).await?;
        assert!(!stale.observation_complete, "old complete census becomes unknown");
        assert_eq!(stale.actual_running, 0, "stale provider count is not presented as actual");
        assert_eq!(stale.drift, 0, "stale provider census has no measured drift");
        let refreshed_workers = [
            observed_worker("replica-worker-a", "replica-work-a", "replica-owner-a", "replica-run-a"),
            observed_worker("replica-worker-b", "replica-work-b", "replica-owner-b", "replica-run-b"),
        ];
        assert!(reconcile(
            &pool_b,
            &schema,
            ReconcileRequest {
                observation_id: "replica-refreshed-census",
                observed_at_ms: database_now_ms(&pool_b).await?,
                complete: true,
                workers: &refreshed_workers,
            },
        )
        .await?
        .accepted);

        sqlx::query(&format!(
            "UPDATE \"{schema}\".scarlett_fleet_worker_heartbeats SET lease_expires_at_ms=0 WHERE reservation_id=$1 AND generation=$2"
        ))
        .bind(&second.fence.reservation_id)
        .bind(second.fence.generation)
        .execute(&pool_a)
        .await?;
        sqlx::query(&format!(
            "UPDATE \"{schema}\".scarlett_fleet_reservations SET lease_expires_at_ms=0 WHERE reservation_id=$1 AND generation=$2"
        ))
        .bind(&second.fence.reservation_id)
        .bind(second.fence.generation)
        .execute(&pool_a)
        .await?;
        assert!(!observe_provider_running(
            &pool_b,
            &schema,
            &second.fence,
            "replica-worker-b",
            "replica-run-b",
            LEASE_MS,
        )
        .await?);
        let before_reconcile = summary(&pool_a, &schema, database_now_ms(&pool_a).await?, 60_000)
            .await?;
        assert!(before_reconcile.observation_complete, "the separate full census remains authoritative");
        assert_eq!(before_reconcile.actual_running, 2, "heartbeat expiry does not rewrite provider census");
        assert_eq!(before_reconcile.ledger_running, 2, "missing heartbeat is not a retirement signal");
        let single_worker_census = [observed_worker(
            "replica-worker-a",
            "replica-work-a",
            "replica-owner-a",
            "replica-run-a",
        )];
        assert!(reconcile(
            &pool_a,
            &schema,
            ReconcileRequest {
                observation_id: "replica-one-worker-census",
                observed_at_ms: database_now_ms(&pool_a).await?,
                complete: true,
                workers: &single_worker_census,
            },
        )
        .await?
        .accepted);
        let status = summary(&pool_a, &schema, database_now_ms(&pool_a).await?, 60_000)
            .await?;
        assert_eq!(status.actual_running, 1, "complete provider census contains one worker");
        assert!(status.observation_complete);
        assert_eq!(status.drift, -1, "complete census surfaces ledger drift");
        assert_eq!(
            get_reservation(&pool_a, &schema, &second.fence.reservation_id)
                .await?
                .map(|reservation| reservation.state),
            Some(ReservationState::Running),
        );
        Ok(())
    }
    .await;

    pool_b.close().await;
    let cleanup = factory_schema::drop_factory_schema(pool_a, &schema).await;
    result?;
    cleanup?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PARITY_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn incomplete_and_delayed_prior_epoch_censuses_preserve_running_generations() -> TestResult {
    let (pool, schema) = factory_schema::fresh_factory_pool("fleetcensusfence").await?;
    let result: TestResult = async {
        ensure_fleet_schema_in(&pool, &schema, policy()?).await?;
        let first_generation = start_worker(
            &pool,
            &schema,
            "census-generation",
            "census-work",
            "census-owner",
            "census-worker",
            "census-run-one",
        )
        .await?;
        let peer = start_worker(
            &pool,
            &schema,
            "census-peer-reservation",
            "census-peer-work",
            "census-peer-owner",
            "census-peer-worker",
            "census-peer-run",
        )
        .await?;

        let prior_epoch_workers = [
            observed_worker("census-worker", "census-work", "census-owner", "census-run-one"),
            observed_worker(
                "census-peer-worker",
                "census-peer-work",
                "census-peer-owner",
                "census-peer-run",
            ),
        ];
        let prior_observed_at_ms = database_now_ms(&pool).await? - 4_000;
        let accepted = reconcile(
            &pool,
            &schema,
            ReconcileRequest {
                observation_id: "census-prior-epoch",
                observed_at_ms: prior_observed_at_ms,
                complete: true,
                workers: &prior_epoch_workers,
            },
        )
        .await?;
        assert!(accepted.accepted);
        assert_eq!(accepted.workers_seen, 2, "the census contains both running workers");
        assert_eq!(accepted.ledger_workers_retired, 0);

        assert!(matches!(
            scarlett_runtime::pg::fleet::release(
                &pool,
                &schema,
                &first_generation.fence,
                TerminalOutcome::Succeeded,
            )
            .await?,
            Some(_)
        ));
        let next_generation = start_worker(
            &pool,
            &schema,
            "census-generation",
            "census-work",
            "census-owner",
            "census-worker",
            "census-run-two",
        )
        .await?;
        assert!(next_generation.fence.generation > first_generation.fence.generation);

        let partial = [observed_worker(
            "census-peer-worker",
            "census-peer-work",
            "census-peer-owner",
            "census-peer-run",
        )];
        let incomplete_observed_at_ms = database_now_ms(&pool).await?;
        let incomplete = reconcile(
            &pool,
            &schema,
            ReconcileRequest {
                observation_id: "census-current-incomplete",
                observed_at_ms: incomplete_observed_at_ms,
                complete: false,
                workers: &partial,
            },
        )
        .await?;
        assert!(incomplete.accepted);
        assert_eq!(incomplete.ledger_workers_retired, 0);
        for reservation_id in ["census-generation", "census-peer-reservation"] {
            assert_eq!(
                get_reservation(&pool, &schema, reservation_id)
                    .await?
                    .map(|reservation| reservation.state),
                Some(ReservationState::Running),
                "an incomplete census must not retire an active peer",
            );
        }

        let delayed = reconcile(
            &pool,
            &schema,
            ReconcileRequest {
                observation_id: "census-prior-epoch",
                observed_at_ms: prior_observed_at_ms,
                complete: true,
                workers: &prior_epoch_workers,
            },
        )
        .await?;
        assert!(!delayed.accepted);
        assert!(delayed.stale, "an older complete census cannot replace the newer epoch");
        assert_eq!(delayed.ledger_workers_retired, 0);
        let current = get_reservation(&pool, &schema, "census-generation")
            .await?
            .ok_or("new generation disappeared")?;
        assert_eq!(current.fence.generation, next_generation.fence.generation);
        assert_eq!(current.state, ReservationState::Running);
        let peer = get_reservation(&pool, &schema, &peer.fence.reservation_id)
            .await?
            .ok_or("active peer disappeared")?;
        assert_eq!(peer.state, ReservationState::Running);
        Ok(())
    }
    .await;

    let cleanup = factory_schema::drop_factory_schema(pool, &schema).await;
    result?;
    cleanup?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PARITY_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn expired_running_recovery_requires_fresh_complete_absence_census() -> TestResult {
    let (pool, schema) = factory_schema::fresh_factory_pool("fleetcensusexpiry").await?;
    let result: TestResult = async {
        ensure_fleet_schema_in(&pool, &schema, policy()?).await?;
        let expired = start_worker(
            &pool,
            &schema,
            "expired-running",
            "expired-work",
            "expired-owner",
            "expired-worker",
            "expired-provider-run",
        )
        .await?;
        let peer = start_worker(
            &pool,
            &schema,
            "expired-peer",
            "expired-peer-work",
            "expired-peer-owner",
            "expired-peer-worker",
            "expired-peer-run",
        )
        .await?;
        let base_observed_at_ms = database_now_ms(&pool).await? - 10_000;
        let lease_expired_at_ms = base_observed_at_ms + 1_000;
        sqlx::query(&format!(
            "UPDATE \"{schema}\".scarlett_fleet_reservations SET lease_expires_at_ms=$3 WHERE reservation_id=$1 AND generation=$2"
        ))
        .bind(&expired.fence.reservation_id)
        .bind(expired.fence.generation)
        .bind(lease_expired_at_ms)
        .execute(&pool)
        .await?;

        let incomplete = reconcile(
            &pool,
            &schema,
            ReconcileRequest {
                observation_id: "expired-running-incomplete",
                observed_at_ms: base_observed_at_ms + 2_000,
                complete: false,
                workers: &[],
            },
        )
        .await?;
        assert!(incomplete.accepted);
        assert_eq!(recover_expired(&pool, &schema, 10).await?, 0);
        assert_eq!(
            get_reservation(&pool, &schema, &expired.fence.reservation_id)
                .await?
                .map(|reservation| reservation.state),
            Some(ReservationState::Running),
            "incomplete observation cannot recover an expired running worker",
        );

        let stale = reconcile(
            &pool,
            &schema,
            ReconcileRequest {
                observation_id: "expired-running-stale",
                observed_at_ms: base_observed_at_ms + 1_000,
                complete: true,
                workers: &[],
            },
        )
        .await?;
        assert!(stale.stale);
        assert_eq!(recover_expired(&pool, &schema, 10).await?, 0);
        assert_eq!(
            get_reservation(&pool, &schema, &expired.fence.reservation_id)
                .await?
                .map(|reservation| reservation.state),
            Some(ReservationState::Running),
            "stale complete observation cannot recover an expired running worker",
        );

        let matching = [observed_worker(
            "expired-worker",
            "expired-work",
            "expired-owner",
            "expired-provider-run",
        )];
        let matching_result = reconcile(
            &pool,
            &schema,
            ReconcileRequest {
                observation_id: "expired-running-matching",
                observed_at_ms: base_observed_at_ms + 3_000,
                complete: true,
                workers: &matching,
            },
        )
        .await?;
        assert!(matching_result.accepted);
        assert_eq!(recover_expired(&pool, &schema, 10).await?, 0);
        assert_eq!(
            get_reservation(&pool, &schema, &expired.fence.reservation_id)
                .await?
                .map(|reservation| reservation.state),
            Some(ReservationState::Running),
            "matching worker in a complete census is retained",
        );

        let absent = [observed_worker(
            "expired-peer-worker",
            "expired-peer-work",
            "expired-peer-owner",
            "expired-peer-run",
        )];
        let complete = reconcile(
            &pool,
            &schema,
            ReconcileRequest {
                observation_id: "expired-running-confirmed-absent",
                observed_at_ms: base_observed_at_ms + 4_000,
                complete: true,
                workers: &absent,
            },
        )
        .await?;
        assert!(complete.accepted);
        assert_eq!(recover_expired(&pool, &schema, 10).await?, 1);
        assert_eq!(
            get_reservation(&pool, &schema, &expired.fence.reservation_id)
                .await?
                .map(|reservation| reservation.state),
            Some(ReservationState::Expired),
            "fresh complete absence is the only recovery trigger for an expired running worker",
        );
        assert_eq!(
            get_reservation(&pool, &schema, &peer.fence.reservation_id)
                .await?
                .map(|reservation| reservation.state),
            Some(ReservationState::Running),
        );
        Ok(())
    }
    .await;

    let cleanup = factory_schema::drop_factory_schema(pool, &schema).await;
    result?;
    cleanup?;
    Ok(())
}
