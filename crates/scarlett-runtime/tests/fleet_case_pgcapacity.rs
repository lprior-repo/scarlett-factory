#[path = "pg/support/factory_schema.rs"]
mod factory_schema;

use scarlett_core::fleet::{
    BlockReason, FleetPolicy, ModelTier, ResourceBudget, ResourceCharge,
};
use scarlett_runtime::pg::fleet::{
    ensure_fleet_schema_in, get_reservation, recover_expired, release, reserve,
    FleetReservation, ReservationFence, ReservationState, ReserveOutcome, ReserveRequest,
    TerminalOutcome,
};
use sqlx::{postgres::PgPoolOptions, PgPool};
use std::{error::Error, time::Duration};

type TestResult = Result<(), Box<dyn Error>>;

fn budget_policy() -> Result<FleetPolicy, scarlett_core::fleet::FleetError> {
    FleetPolicy::new(
        8,
        99,
        ResourceBudget {
            builds: 2,
            gpu_slots: 2,
            memory_bytes: 100,
            disk_bytes: 100,
        },
    )
}

fn claim<'a>(reservation_id: &'a str, work_id: &'a str) -> ReserveRequest<'a> {
    claim_with_owner(
        reservation_id,
        work_id,
        reservation_id,
        ResourceCharge {
            builds: 0,
            gpu_slots: 0,
            memory_bytes: 60,
            disk_bytes: 0,
        },
        30_000,
    )
}

fn full_claim<'a>(reservation_id: &'a str, work_id: &'a str, lease_ms: i64) -> ReserveRequest<'a> {
    claim_with_charge(
        reservation_id,
        work_id,
        ResourceCharge {
            builds: 2,
            gpu_slots: 2,
            memory_bytes: 100,
            disk_bytes: 100,
        },
        lease_ms,
    )
}

fn claim_with_charge<'a>(
    reservation_id: &'a str,
    work_id: &'a str,
    resources: ResourceCharge,
    lease_ms: i64,
) -> ReserveRequest<'a> {
    claim_with_owner(
        reservation_id,
        work_id,
        reservation_id,
        resources,
        lease_ms,
    )
}

fn claim_with_owner<'a>(
    reservation_id: &'a str,
    work_id: &'a str,
    owner_id: &'a str,
    resources: ResourceCharge,
    lease_ms: i64,
) -> ReserveRequest<'a> {
    ReserveRequest {
        reservation_id,
        work_id,
        owner_id,
        repo_id: "capacity-repo",
        role: "builder",
        provider: "ai-deals",
        model: "auto",
        effort: None,
        model_tier: ModelTier::Auto,
        resources,
        reserved_slots: 1,
        lease_ms,
    }
}

fn orthogonal_claim<'a>(reservation_id: &'a str, work_id: &'a str) -> ReserveRequest<'a> {
    claim_with_charge(
        reservation_id,
        work_id,
        ResourceCharge {
            builds: 2,
            gpu_slots: 2,
            memory_bytes: 0,
            disk_bytes: 100,
        },
        30_000,
    )
}

async fn independent_pool(schema: &str) -> Result<PgPool, Box<dyn Error>> {
    let url = factory_schema::disposable_test_url()?;
    let search_path = schema.to_owned();
    Ok(PgPoolOptions::new()
        .max_connections(2)
        .after_connect(move |connection, _meta| {
            let search_path = search_path.clone();
            Box::pin(async move {
                sqlx::query(&format!("SET search_path TO {search_path}"))
                    .execute(&mut *connection)
                    .await?;
                Ok(())
            })
        })
        .connect(&url)
        .await?)
}

fn reservation(outcome: ReserveOutcome) -> FleetReservation {
    match outcome {
        ReserveOutcome::Granted(reservation) => reservation,
        ReserveOutcome::Waiting(position) => {
            panic!("expected immediate reservation, received queue position: {position:?}")
        }
        ReserveOutcome::Rejected(reason) => {
            panic!("expected reservation, received rejection: {reason:?}")
        }
    }
}

#[tokio::test]
#[ignore = "requires SCARLETT_PARITY_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn independent_pg_pools_serialize_joint_resource_admission_and_release_expired_and_cancelled_charges(
) -> TestResult {
    let (pool_a, schema) = factory_schema::fresh_factory_pool("fleetcapacity").await?;
    let pool_b = match independent_pool(&schema).await {
        Ok(pool) => pool,
        Err(error) => {
            factory_schema::drop_factory_schema(pool_a, &schema).await?;
            return Err(error);
        }
    };

    let result: TestResult = async {
        ensure_fleet_schema_in(&pool_a, &schema, budget_policy()?).await?;

        let (first, second) = tokio::join!(
            reserve(
                &pool_a,
                &schema,
                claim_with_owner(
                    "joint-a",
                    "joint-work-a",
                    "joint-owner-a",
                    ResourceCharge {
                        builds: 1,
                        gpu_slots: 1,
                        memory_bytes: 60,
                        disk_bytes: 60,
                    },
                    30_000,
                ),
            ),
            reserve(
                &pool_b,
                &schema,
                claim_with_owner(
                    "joint-b",
                    "joint-work-b",
                    "joint-owner-b",
                    ResourceCharge {
                        builds: 1,
                        gpu_slots: 1,
                        memory_bytes: 60,
                        disk_bytes: 60,
                    },
                    30_000,
                ),
            ),
        );
        let expired_reservation = match (first, second) {
            (
                Ok(ReserveOutcome::Granted(reservation)),
                Ok(ReserveOutcome::Rejected(BlockReason::ResourceBudget)),
            )
            | (
                Ok(ReserveOutcome::Rejected(BlockReason::ResourceBudget)),
                Ok(ReserveOutcome::Granted(reservation)),
            ) => reservation,
            outcomes => panic!("joint admission must reserve exactly one individually fitting claim: {outcomes:?}"),
        };
        assert_eq!(
            expired_reservation.resources,
            ResourceCharge {
                builds: 1,
                gpu_slots: 1,
                memory_bytes: 60,
                disk_bytes: 60,
            }
        );
        assert_eq!(expired_reservation.reserved_slots, 1);
        let orthogonal_blocked = reserve(
            &pool_b,
            &schema,
            orthogonal_claim("orthogonal-blocked", "orthogonal-blocked-work"),
        )
        .await?;
        assert!(
            matches!(
                orthogonal_blocked,
                ReserveOutcome::Rejected(BlockReason::ResourceBudget)
            ),
            "second claim exceeding the build, GPU, and disk pools must be rejected: {orthogonal_blocked:?}"
        );
        let memory_overflow = reserve(
            &pool_a,
            &schema,
            claim("memory-overflow", "memory-overflow-work"),
        )
        .await?;
        assert!(
            matches!(
                memory_overflow,
                ReserveOutcome::Rejected(BlockReason::ResourceBudget)
            ),
            "memory pool overflow must be rejected independently of build, GPU, and disk capacity: {memory_overflow:?}"
        );
        assert!(
            release(
                &pool_a,
                &schema,
                &expired_reservation.fence,
                TerminalOutcome::Cancelled,
            )
            .await?
            .is_some()
        );
        let orthogonal = reservation(
            reserve(
                &pool_b,
                &schema,
                orthogonal_claim("orthogonal", "orthogonal-work"),
            )
            .await?,
        );
        assert_eq!(orthogonal.resources.builds, 2);
        assert_eq!(orthogonal.resources.gpu_slots, 2);
        assert_eq!(orthogonal.resources.disk_bytes, 100);
        assert_eq!(orthogonal.resources.memory_bytes, 0);
        let memory_only = reservation(
            reserve(
                &pool_a,
                &schema,
                claim("memory-only", "memory-only-work"),
            )
            .await?,
        );
        assert_eq!(memory_only.resources.memory_bytes, 60);
        assert_eq!(memory_only.resources.disk_bytes, 0);
        assert!(
            release(&pool_a, &schema, &orthogonal.fence, TerminalOutcome::Cancelled)
                .await?
                .is_some()
        );
        assert!(
            release(&pool_b, &schema, &memory_only.fence, TerminalOutcome::Cancelled)
                .await?
                .is_some()
        );

        let expiring = reservation(
            reserve(
                &pool_b,
                &schema,
                full_claim("expiry-release", "expiry-work", 1_000),
            )
            .await?,
        );
        tokio::time::sleep(Duration::from_millis(1_200)).await;
        let before_recovery = scarlett_runtime::pg::fleet::summary(
            &pool_a,
            &schema,
            sqlx::query_scalar("SELECT (EXTRACT(EPOCH FROM clock_timestamp()) * 1000)::bigint")
                .fetch_one(&pool_a)
                .await?,
            60_000,
        )
        .await?;
        assert_eq!(before_recovery.reserved_slots, 0, "expired reserved leases do not consume capacity before recovery");
        assert_eq!(before_recovery.resource_usage, ResourceCharge::ZERO, "expired reserved claims do not consume resource budgets before recovery");
        assert_eq!(recover_expired(&pool_a, &schema, 8).await?, 1);
        let expired = get_reservation(&pool_b, &schema, &expiring.fence.reservation_id)
            .await?
            .ok_or("expired reservation disappeared")?;
        assert_eq!(expired.fence, expiring.fence);
        assert_eq!(expired.state, ReservationState::Expired);
        assert_eq!(expired.resources, expiring.resources);

        let after_expiry = reservation(
            reserve(
                &pool_b,
                &schema,
                full_claim("after-expiry", "after-expiry-work", 30_000),
            )
            .await?,
        );
        let stale_fence = ReservationFence {
            generation: after_expiry.fence.generation + 1,
            ..after_expiry.fence.clone()
        };
        assert!(
            release(&pool_a, &schema, &stale_fence, TerminalOutcome::Cancelled)
                .await?
                .is_none(),
            "a stale generation must not release the active resource charge"
        );
        assert!(matches!(
            reserve(
                &pool_a,
                &schema,
                full_claim("blocked-by-live", "blocked-live-work", 30_000),
            )
            .await?,
            ReserveOutcome::Rejected(BlockReason::ResourceBudget)
        ));

        let receipt = release(
            &pool_b,
            &schema,
            &after_expiry.fence,
            TerminalOutcome::Cancelled,
        )
        .await?;
        assert!(receipt.is_some(), "the current owner fence should cancel the reservation");
        let after_cancel = reserve(
            &pool_a,
            &schema,
            full_claim("after-cancel", "after-cancel-work", 30_000),
        )
        .await?;
        assert!(
            matches!(after_cancel, ReserveOutcome::Granted(_)),
            "a confirmed fenced cancellation must release the full resource charge"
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
