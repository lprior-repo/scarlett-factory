#[allow(dead_code)]
#[path = "pg/support/factory_schema.rs"]
mod factory_schema;

use scarlett_core::fleet::{FleetPolicy, ModelTier, ResourceBudget, ResourceCharge};
use scarlett_runtime::{
    fleet_metrics::{
        FleetMetricEvent, FleetMetricKind, FleetMetricOutcome, FleetMetricsError,
        record_event_in_tx, throughput_in_schema,
    },
    pg::fleet::{
        PromotionOutcome, ReserveOutcome, ReserveRequest, TerminalOutcome, ensure_fleet_schema_in,
        promote, release, reserve,
    },
};
use std::error::Error;

type TestResult = Result<(), Box<dyn Error>>;

fn request<'a>(reservation_id: &'a str, work_id: &'a str, owner_id: &'a str) -> ReserveRequest<'a> {
    ReserveRequest {
        project_id: "fixture-project",
        reservation_id,
        work_id,
        owner_id,
        repo_id: "repo-metrics-case",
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

fn event(
    event_id: &str,
    reservation_id: &str,
    kind: FleetMetricKind,
    occurred_at_ms: i64,
    outcome: Option<FleetMetricOutcome>,
    worker_id: Option<&str>,
) -> FleetMetricEvent {
    FleetMetricEvent {
        event_id: event_id.to_owned(),
        reservation_id: reservation_id.to_owned(),
        generation: 1,
        kind,
        occurred_at_ms,
        model_tier: ModelTier::Auto,
        owner_id: "owner-metrics-case".to_owned(),
        worker_id: worker_id.map(str::to_owned),
        outcome,
    }
}

#[tokio::test]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn disposable_postgres_metrics_are_idempotent_windowed_and_distinguish_shipments()
-> TestResult {
    let (pool, schema) = factory_schema::fresh_factory_pool("metrics").await?;
    let result: TestResult = async {
        let initial_policy = FleetPolicy::new(4, 99, ResourceBudget::UNLIMITED)?;
        ensure_fleet_schema_in(&pool, &schema, initial_policy).await?;

        let successful = reserve(
            &pool,
            &schema,
            request("reservation-success", "work-success", "owner-success"),
        )
        .await?;
        let successful = match successful {
            ReserveOutcome::Granted(reservation) => reservation,
            other => return Err(format!("success reservation was not granted: {other:?}").into()),
        };
        let duplicate = reserve(
            &pool,
            &schema,
            request("reservation-success", "work-success", "owner-success"),
        )
        .await?;
        assert!(matches!(duplicate, ReserveOutcome::Granted(_)));
        let successful = match promote(
            &pool,
            &schema,
            &successful.fence,
            "worker-success",
            "run-success",
        )
        .await?
        {
            PromotionOutcome::Promoted(reservation) => reservation,
            other => return Err(format!("success promotion was rejected: {other:?}").into()),
        };
        release(
            &pool,
            &schema,
            &successful.fence,
            TerminalOutcome::Succeeded,
        )
        .await?;

        let failed = reserve(
            &pool,
            &schema,
            request("reservation-failure", "work-failure", "owner-failure"),
        )
        .await?;
        let failed = match failed {
            ReserveOutcome::Granted(reservation) => reservation,
            other => return Err(format!("failure reservation was not granted: {other:?}").into()),
        };
        let failed = match promote(
            &pool,
            &schema,
            &failed.fence,
            "worker-failure",
            "run-failure",
        )
        .await?
        {
            PromotionOutcome::Promoted(reservation) => reservation,
            other => return Err(format!("failure promotion was rejected: {other:?}").into()),
        };
        release(&pool, &schema, &failed.fence, TerminalOutcome::Failed).await?;

        let now_ms: i64 =
            sqlx::query_scalar("SELECT (EXTRACT(EPOCH FROM clock_timestamp()) * 1000)::bigint")
                .fetch_one(&pool)
                .await?;
        let admission_event_id = "fleet:reservation-success:1:admitted";
        let admission_time_ms: i64 = sqlx::query_scalar(&format!(
            "SELECT occurred_at_ms FROM \"{schema}\".fleet_metric_events WHERE event_id = $1"
        ))
        .bind(admission_event_id)
        .fetch_one(&pool)
        .await?;
        let mut tx = pool.begin().await?;
        let original_admission = FleetMetricEvent {
            owner_id: "owner-success".to_owned(),
            ..event(
                admission_event_id,
                "reservation-success",
                FleetMetricKind::AdmissionStarted,
                admission_time_ms,
                None,
                None,
            )
        };
        record_event_in_tx(&mut tx, &schema, &original_admission).await?;
        let conflicting_admission = FleetMetricEvent {
            occurred_at_ms: admission_time_ms + 1,
            ..original_admission
        };
        assert!(matches!(
            record_event_in_tx(&mut tx, &schema, &conflicting_admission).await,
            Err(FleetMetricsError::EventIdConflict)
        ));
        record_event_in_tx(
            &mut tx,
            &schema,
            &event(
                "old-admission",
                "reservation-old",
                FleetMetricKind::AdmissionStarted,
                now_ms - 60_001,
                None,
                None,
            ),
        )
        .await?;
        record_event_in_tx(
            &mut tx,
            &schema,
            &event(
                "shipment-verified",
                "reservation-success",
                FleetMetricKind::ShipmentVerified,
                now_ms,
                None,
                Some("worker-success"),
            ),
        )
        .await?;
        for (event_id, reservation_id, kind, occurred_at_ms, outcome, worker_id) in [
            (
                "old-admission-a",
                "old-reservation-a",
                FleetMetricKind::AdmissionStarted,
                1_000,
                None,
                None,
            ),
            (
                "old-admission-b",
                "old-reservation-b",
                FleetMetricKind::AdmissionStarted,
                2_000,
                None,
                None,
            ),
            (
                "old-start",
                "old-reservation-a",
                FleetMetricKind::WorkerStarted,
                3_000,
                None,
                Some("old-worker"),
            ),
            (
                "old-settled",
                "old-reservation-a",
                FleetMetricKind::WorkerSettled,
                4_000,
                Some(FleetMetricOutcome::Succeeded),
                Some("old-worker"),
            ),
            (
                "old-shipment",
                "old-reservation-a",
                FleetMetricKind::ShipmentVerified,
                5_000,
                None,
                Some("old-worker"),
            ),
        ] {
            record_event_in_tx(
                &mut tx,
                &schema,
                &event(
                    event_id,
                    reservation_id,
                    kind,
                    occurred_at_ms,
                    outcome,
                    worker_id,
                ),
            )
            .await?;
        }
        tx.commit().await?;

        let throughput = throughput_in_schema(&pool, &schema, now_ms, 60_000).await?;
        assert_eq!(throughput.window_ms, 60_000);
        assert_eq!(throughput.admissions_started, 2);
        assert_eq!(throughput.admissions_per_minute, 2.0);
        assert_eq!(throughput.worker_starts, 2);
        assert_eq!(throughput.completions, 2);
        assert_eq!(throughput.completions_per_minute, 2.0);
        assert_eq!(throughput.completion_successes, 1);
        assert_eq!(throughput.failures, 1);
        assert_eq!(throughput.failures_per_minute, 1.0);
        assert_eq!(throughput.verified_shipments, Some(1));
        assert_ne!(throughput.verified_shipments, Some(throughput.completions));

        use scarlett_runtime::fleet_metrics::{has_events_before_in_tx, prune_before_in_tx};
        let (first_batch, second_batch, third_batch) = tokio::try_join!(
            async {
                let mut tx = pool.begin().await?;
                let count = prune_before_in_tx(&mut tx, &schema, 3_600_000, 2).await?;
                tx.commit().await?;
                Ok::<_, Box<dyn Error>>(count)
            },
            async {
                let mut tx = pool.begin().await?;
                let count = prune_before_in_tx(&mut tx, &schema, 3_600_000, 2).await?;
                tx.commit().await?;
                Ok::<_, Box<dyn Error>>(count)
            },
            async {
                let mut tx = pool.begin().await?;
                let count = prune_before_in_tx(&mut tx, &schema, 3_600_000, 2).await?;
                tx.commit().await?;
                Ok::<_, Box<dyn Error>>(count)
            },
        )?;
        assert_eq!(first_batch + second_batch + third_batch, 5);
        let mut empty_batch = pool.begin().await?;
        assert_eq!(
            prune_before_in_tx(&mut empty_batch, &schema, 3_600_000, 2).await?,
            0
        );
        assert!(!has_events_before_in_tx(&mut empty_batch, &schema, 3_600_000).await?);
        empty_batch.commit().await?;
        let rolled_up = throughput_in_schema(&pool, &schema, 3_600_000, 3_600_000).await?;
        assert_eq!(rolled_up.admissions_started, 2);
        assert_eq!(rolled_up.worker_starts, 1);
        assert_eq!(rolled_up.completions, 1);
        assert_eq!(rolled_up.verified_shipments, Some(1));
        Ok(())
    }
    .await;

    let cleanup = factory_schema::drop_factory_schema(pool, &schema).await;
    result?;
    cleanup?;
    Ok(())
}
