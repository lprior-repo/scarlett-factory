#[path = "pg/support/factory_schema.rs"]
mod factory_schema;

use scarlett_core::fleet::{FleetPolicy, ModelTier, ResourceBudget, ResourceCharge};
use scarlett_runtime::pg::fleet::{
    FleetError, FleetReservation, PromotionOutcome, ReservationState, ReserveOutcome,
    ReserveRequest, TerminalOutcome, ensure_fleet_schema_in, get_reservation, promote, release,
    renew, reserve,
};
use sqlx::PgPool;
use std::error::Error;

type TestResult = Result<(), Box<dyn Error>>;

fn policy() -> Result<FleetPolicy, scarlett_core::fleet::FleetError> {
    FleetPolicy::new(8, 99, ResourceBudget::UNLIMITED)
}

fn request<'a>(reservation_id: &'a str, work_id: &'a str, owner_id: &'a str) -> ReserveRequest<'a> {
    ReserveRequest {
        project_id: "fixture-project",
        reservation_id,
        work_id,
        owner_id,
        repo_id: "repo-generation",
        role: "builder",
        provider: "ai-deals",
        model: "auto",
        effort: None,
        model_tier: ModelTier::Auto,
        resources: ResourceCharge::ZERO,
        reserved_slots: 1,
        lease_ms: 1_000,
    }
}

async fn reservation_event_count(
    pool: &PgPool,
    schema: &str,
    reservation_id: &str,
) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar(&format!(
        "SELECT count(*) FROM \"{schema}\".fleet_metric_events
         WHERE reservation_id = $1"
    ))
    .bind(reservation_id)
    .fetch_one(pool)
    .await
}

async fn expire_reservation(
    pool: &PgPool,
    schema: &str,
    reservation_id: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query(&format!(
        "UPDATE \"{schema}\".scarlett_fleet_reservations
         SET lease_expires_at_ms = 0 WHERE reservation_id = $1"
    ))
    .bind(reservation_id)
    .execute(pool)
    .await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn expired_reservation_generation_fences_delayed_owner_effects() -> TestResult {
    let (pool, schema) = factory_schema::fresh_factory_pool("fleetgeneration").await?;
    let result: TestResult = async {
        ensure_fleet_schema_in(&pool, &schema, policy()?).await?;
        let first = match reserve(
            &pool,
            &schema,
            request(
                "reservation-generation",
                "work-generation-first",
                "owner-first",
            ),
        )
        .await?
        {
            ReserveOutcome::Granted(reservation) => reservation,
            rejected => return Err(format!("first reservation was rejected: {rejected:?}").into()),
        };
        assert_eq!(first.state, ReservationState::Reserved);
        assert_eq!(first.fence.generation, 1);

        expire_reservation(&pool, &schema, &first.fence.reservation_id).await?;
        let successor = match reserve(
            &pool,
            &schema,
            request(
                "reservation-generation",
                "work-generation-first",
                "owner-successor",
            ),
        )
        .await?
        {
            ReserveOutcome::Granted(reservation) => reservation,
            rejected => {
                return Err(format!("successor reservation was rejected: {rejected:?}").into());
            }
        };
        assert_eq!(successor.fence.generation, first.fence.generation + 1);
        assert_eq!(successor.fence.work_id, "work-generation-first");
        assert_eq!(successor.fence.owner_id, "owner-successor");
        let successor = match promote(
            &pool,
            &schema,
            &successor.fence,
            "worker-successor",
            "run-successor",
        )
        .await?
        {
            PromotionOutcome::Promoted(reservation) => reservation,
            rejected => return Err(format!("successor did not start: {rejected:?}").into()),
        };
        assert_eq!(successor.state, ReservationState::Running);
        assert_eq!(
            successor.fence.worker_id.as_deref(),
            Some("worker-successor")
        );
        let events_before_stale_effects =
            reservation_event_count(&pool, &schema, &successor.fence.reservation_id).await?;

        assert!(
            !renew(&pool, &schema, &first.fence, 1_000).await?,
            "a delayed renew from the expired generation must be fenced"
        );
        assert!(
            matches!(
                promote(
                    &pool,
                    &schema,
                    &first.fence,
                    "worker-from-old-generation",
                    "run-from-old-generation",
                )
                .await,
                Err(FleetError::StaleReservation)
            ),
            "a delayed promotion from the expired generation must be rejected as stale"
        );
        assert!(
            release(&pool, &schema, &first.fence, TerminalOutcome::Succeeded)
                .await?
                .is_none(),
            "a stale release must not return a terminal receipt"
        );

        let final_state: FleetReservation =
            get_reservation(&pool, &schema, &successor.fence.reservation_id)
                .await?
                .ok_or("successor reservation disappeared after stale effects")?;
        assert_eq!(final_state, successor);
        assert_eq!(final_state.state, ReservationState::Running);
        assert_eq!(
            final_state.fence.worker_id.as_deref(),
            Some("worker-successor")
        );
        let effect_state: (String, Option<String>, Option<String>, Option<String>) =
            sqlx::query_as(&format!(
                "SELECT status, outcome, provider_run_id, worker_id
                 FROM \"{schema}\".scarlett_fleet_reservations
                 WHERE reservation_id = $1"
            ))
            .bind(&successor.fence.reservation_id)
            .fetch_one(&pool)
            .await?;
        assert_eq!(
            effect_state,
            (
                "running".to_owned(),
                None,
                Some("run-successor".to_owned()),
                Some("worker-successor".to_owned()),
            ),
            "stale effects must not replace the successor's run or terminalize it"
        );
        assert_eq!(
            reservation_event_count(&pool, &schema, &successor.fence.reservation_id).await?,
            events_before_stale_effects,
            "stale calls must not emit successor lifecycle metrics"
        );
        Ok(())
    }
    .await;

    let cleanup = factory_schema::drop_factory_schema(pool, &schema).await;
    result?;
    cleanup?;
    Ok(())
}
