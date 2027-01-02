#[path = "pg/support/factory_schema.rs"]
mod factory_schema;

use scarlett_core::fleet::{BlockReason, FleetPolicy, ModelTier, ResourceBudget, ResourceCharge};
use scarlett_runtime::pg::fleet::{
    FleetReservation, ObservedWorker, PromotionOutcome, ReconcileRequest, ReserveOutcome,
    ReserveRequest, TerminalOutcome, ensure_fleet_schema_in, promote, reconcile, release, reserve,
    summary,
};
use sqlx::PgPool;
use std::{error::Error, time::Duration};

type TestResult = Result<(), Box<dyn Error>>;

fn policy() -> Result<FleetPolicy, scarlett_core::fleet::FleetError> {
    FleetPolicy::new(64, 20, ResourceBudget::UNLIMITED)
}

fn sol_request<'a>(
    reservation_id: &'a str,
    work_id: &'a str,
    owner_id: &'a str,
) -> ReserveRequest<'a> {
    ReserveRequest {
        project_id: "fixture-project",
        reservation_id,
        work_id,
        owner_id,
        repo_id: "repo-sol",
        role: "builder",
        provider: "openai-codex",
        model: "gpt-6.2-sol",
        effort: Some("low"),
        model_tier: ModelTier::SolLow,
        resources: ResourceCharge::ZERO,
        reserved_slots: 1,
        lease_ms: 30_000,
    }
}

fn auto_request<'a>(
    reservation_id: &'a str,
    work_id: &'a str,
    owner_id: &'a str,
) -> ReserveRequest<'a> {
    ReserveRequest {
        project_id: "fixture-project",
        reservation_id,
        work_id,
        owner_id,
        repo_id: "repo-auto",
        role: "builder",
        provider: "ai-deals",
        model: "auto",
        effort: None,
        model_tier: ModelTier::Auto,
        resources: ResourceCharge::ZERO,
        reserved_slots: 1,
        lease_ms: 30_000,
    }
}

fn auto_workers(count: usize) -> Vec<ObservedWorker> {
    (0..count)
        .map(|index| ObservedWorker {
            worker_id: format!("auto-worker-{index}"),
            provider_run_id: Some(format!("auto-run-{index}")),
            work_id: Some(format!("auto-work-{index}")),
            owner_id: format!("auto-owner-{index}"),
            repo_id: "repo-auto".to_owned(),
            role: "builder".to_owned(),
            model_tier: ModelTier::Auto,
            resources: ResourceCharge::ZERO,
        })
        .collect()
}

async fn start_auto_workers(pool: &PgPool, schema: &str, first: usize, end: usize) -> TestResult {
    for index in first..end {
        let reservation = match reserve(
            pool,
            schema,
            auto_request(
                &format!("auto-reservation-{index}"),
                &format!("auto-work-{index}"),
                &format!("auto-owner-{index}"),
            ),
        )
        .await?
        {
            ReserveOutcome::Granted(reservation) => reservation,
            outcome => {
                return Err(format!("expected Auto worker reservation, got {outcome:?}").into());
            }
        };
        let worker_id = format!("auto-worker-{index}");
        let run_id = format!("auto-run-{index}");
        if !matches!(
            promote(pool, schema, &reservation.fence, &worker_id, &run_id).await?,
            PromotionOutcome::Promoted(_)
        ) {
            return Err(format!("expected Auto worker {index} to be promoted").into());
        }
    }
    Ok(())
}

async fn db_time_after(pool: &PgPool, after_ms: Option<i64>) -> Result<i64, Box<dyn Error>> {
    for _ in 0..100 {
        let now: chrono::DateTime<chrono::Utc> = sqlx::query_scalar("SELECT clock_timestamp()")
            .fetch_one(pool)
            .await?;
        let now = now.timestamp_millis();
        if after_ms.is_none_or(|previous| now > previous) {
            return Ok(now);
        }
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
    Err("database clock did not advance beyond the previous observation timestamp".into())
}

async fn record_autos(
    pool: &PgPool,
    schema: &str,
    observation_id: &str,
    observed_at_ms: i64,
    count: usize,
) -> TestResult {
    let workers = auto_workers(count);
    let result = reconcile(
        pool,
        schema,
        ReconcileRequest {
            observation_id,
            observed_at_ms,
            complete: true,
            workers: &workers,
        },
    )
    .await?;
    assert!(
        result.accepted,
        "the complete worker census should be accepted"
    );
    Ok(())
}

async fn admitted_sol(
    pool: &PgPool,
    schema: &str,
    reservation_id: &str,
    work_id: &str,
    owner_id: &str,
) -> Result<FleetReservation, Box<dyn Error>> {
    match reserve(pool, schema, sol_request(reservation_id, work_id, owner_id)).await? {
        ReserveOutcome::Granted(reservation) => Ok(reservation),
        outcome => {
            Err(format!("expected the ratio-supported Sol reservation, got {outcome:?}").into())
        }
    }
}

#[tokio::test]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn promotion_accepts_sol_low_at_the_exact_auto_ratio_boundary() -> TestResult {
    let (pool, schema) = factory_schema::fresh_factory_pool("fleetpgsolboundary").await?;
    let result: TestResult = async {
        ensure_fleet_schema_in(&pool, &schema, policy()?).await?;
        start_auto_workers(&pool, &schema, 0, 20).await?;
        let observed_at_ms = db_time_after(&pool, None).await?;
        record_autos(&pool, &schema, "autos-at-boundary", observed_at_ms, 20).await?;
        let reservation =
            admitted_sol(&pool, &schema, "sol-reservation", "sol-work", "sol-owner").await?;

        let promoted = promote(
            &pool,
            &schema,
            &reservation.fence,
            "sol-worker",
            "sol-provider-run",
        )
        .await?;
        assert!(
            matches!(promoted, PromotionOutcome::Promoted(_)),
            "20 observed running Auto workers permit exactly one SolLow promotion"
        );
        let status = summary(&pool, &schema, observed_at_ms, 60_000).await?;
        assert_eq!(status.running_sol_low, 1);
        assert_eq!(status.reserved_sol_low, 0);
        Ok(())
    }
    .await;

    let cleanup = factory_schema::drop_factory_schema(pool, &schema).await;
    result?;
    cleanup?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn promotion_ignores_an_expired_sol_low_reservation() -> TestResult {
    let (pool, schema) = factory_schema::fresh_factory_pool("fleetpgsolexpired").await?;
    let result: TestResult = async {
        ensure_fleet_schema_in(&pool, &schema, policy()?).await?;
        start_auto_workers(&pool, &schema, 0, 20).await?;
        let observed_at_ms = db_time_after(&pool, None).await?;
        record_autos(&pool, &schema, "autos", observed_at_ms, 20).await?;
        let live = admitted_sol(&pool, &schema, "sol-live", "sol-work", "sol-owner").await?;
        // The worker holding this one died before it started.
        let copied = sqlx::query(&format!(
            "INSERT INTO \"{schema}\".scarlett_fleet_reservations
             SELECT (jsonb_populate_record(r, '{{\"reservation_id\":\"sol-dead\",\"work_id\":\"dead-work\",\"owner_id\":\"dead-owner\",\"lease_expires_at_ms\":1}}'::jsonb)).*
             FROM \"{schema}\".scarlett_fleet_reservations r WHERE reservation_id='sol-live'"
        ))
        .execute(&pool)
        .await?;
        assert_eq!(copied.rows_affected(), 1);
        let promoted = promote(&pool, &schema, &live.fence, "sol-worker", "sol-run").await?;
        assert!(
            matches!(promoted, PromotionOutcome::Promoted(_)),
            "an expired reservation must not use up the only SolLow place: {promoted:?}"
        );
        Ok(())
    }
    .await;

    let cleanup = factory_schema::drop_factory_schema(pool, &schema).await;
    result?;
    cleanup?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn promotion_rechecks_sol_low_ratio_after_auto_attrition_without_reservation_bypass()
-> TestResult {
    let (pool, schema) = factory_schema::fresh_factory_pool("fleetpgsolattrit").await?;
    let result: TestResult = async {
        ensure_fleet_schema_in(&pool, &schema, policy()?).await?;
        start_auto_workers(&pool, &schema, 0, 19).await?;
        let mut observed_at_ms = db_time_after(&pool, None).await?;
        record_autos(&pool, &schema, "autos-before-boundary", observed_at_ms, 19).await?;
        let auto_reservation = reserve(
            &pool,
            &schema,
            auto_request("reserved-auto", "reserved-auto-work", "reserved-auto-owner"),
        )
        .await?;
        let auto_reservation = match auto_reservation {
            ReserveOutcome::Granted(reservation) => reservation,
            outcome => return Err(format!("expected the 20th Auto reservation, got {outcome:?}").into()),
        };
        let unsupported_sol = reserve(
            &pool,
            &schema,
            sol_request("sol-below-boundary", "sol-below-boundary-work", "sol-below-boundary-owner"),
        )
        .await?;
        assert!(
            matches!(unsupported_sol, ReserveOutcome::Rejected(BlockReason::SolLowRatio)),
            "19 observed Autos provide no SolLow capacity, and an Auto reservation cannot increase the numerator"
        );
        assert!(matches!(
            promote(&pool, &schema, &auto_reservation.fence, "auto-worker-19", "auto-run-19").await?,
            PromotionOutcome::Promoted(_)
        ));

        observed_at_ms = db_time_after(&pool, Some(observed_at_ms)).await?;
        record_autos(&pool, &schema, "autos-at-boundary", observed_at_ms, 20).await?;
        let reservation = match reserve(
            &pool,
            &schema,
            sol_request(
                "sol-below-boundary",
                "sol-below-boundary-work",
                "sol-below-boundary-owner",
            ),
        )
        .await?
        {
            ReserveOutcome::Granted(reservation) => reservation,
            outcome => return Err(format!("expected the previously queued Sol request to become eligible, got {outcome:?}").into()),
        };

        for attempt in 0..4 {
            let outcome = reserve(
                &pool,
                &schema,
                sol_request(
                    &format!("extra-sol-reservation-{attempt}"),
                    &format!("extra-sol-work-{attempt}"),
                    &format!("extra-sol-owner-{attempt}"),
                ),
            )
            .await?;
            assert!(
                matches!(outcome, ReserveOutcome::Rejected(BlockReason::SolLowRatio)),
                "an existing SolLow reservation consumes the only place at the 20-Auto boundary"
            );
        }
        let receipt = release(
            &pool,
            &schema,
            &auto_reservation.fence,
            TerminalOutcome::Cancelled,
        )
        .await?;
        assert!(receipt.is_some(), "the 20th Auto worker release removes its running ledger count");
        observed_at_ms = db_time_after(&pool, Some(observed_at_ms)).await?;
        record_autos(&pool, &schema, "autos-after-attrition", observed_at_ms, 19).await?;
        let promoted = promote(
            &pool,
            &schema,
            &reservation.fence,
            "sol-worker",
            "sol-provider-run",
        )
        .await?;
        assert!(
            matches!(promoted, PromotionOutcome::Rejected(BlockReason::SolLowRatio)),
            "19 observed Auto workers provide no SolLow capacity even if a reservation was admitted earlier"
        );

        let status = summary(&pool, &schema, observed_at_ms, 60_000).await?;
        assert_eq!(status.running_sol_low, 0);
        assert_eq!(status.reserved_sol_low, 1, "ratio rejection leaves the reservation charged");
        for attempt in 0..4 {
            let outcome = reserve(
                &pool,
                &schema,
                sol_request(
                    &format!("retry-sol-reservation-{attempt}"),
                    &format!("retry-sol-work-{attempt}"),
                    &format!("retry-sol-owner-{attempt}"),
                ),
            )
            .await?;
            assert!(
                matches!(outcome, ReserveOutcome::Rejected(BlockReason::SolLowRatio)),
                "repeated reservation attempts cannot bypass the ratio or a rejected promotion"
            );
        }
        let still_reserved = promote(
            &pool,
            &schema,
            &reservation.fence,
            "sol-worker-retry",
            "sol-provider-run-retry",
        )
        .await?;
        assert!(matches!(
            still_reserved,
            PromotionOutcome::Rejected(BlockReason::SolLowRatio)
        ));
        Ok(())
    }
    .await;

    let cleanup = factory_schema::drop_factory_schema(pool, &schema).await;
    result?;
    cleanup?;
    Ok(())
}
