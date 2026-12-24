use std::{error::Error, sync::Arc};

use scarlett_runtime::pg::work_item_funding::{
    AttemptIdentity, CallStatus, FundingError, ReservationStatus, adopt_current_retry,
    mark_unknown, release_retry, reserve_call, reserve_initial_attempt, reserve_next_call,
    reserve_retry, set_work_item_limit, settle_call, settle_call_in_for_attempt,
};
use sqlx::PgPool;
use tokio::sync::Barrier;

#[allow(dead_code)]
#[path = "support/factory_schema.rs"]
mod factory_schema;

pub(super) type TestResult = Result<(), Box<dyn Error>>;
pub(super) const ORG: &str = "org-funding";
pub(super) const PROJECT: &str = "project-funding";
pub(super) const ITEM: &str = "item-funding";

pub(super) fn uuid(n: u64) -> String {
    format!("00000000-0000-4000-8000-{n:012x}")
}

pub(super) async fn create_binding(
    pool: &PgPool,
    pending_id: &str,
    binding_id: &str,
    work_item_id: &str,
) -> TestResult {
    sqlx::query(
        "INSERT INTO factory_run_bindings (id, org_id, factory_project_id, work_item_id, role, \
         thread_id, resource_id, session_id, branch, status, created_at) \
         VALUES ($1::uuid, $2, $3, $4, 'worker', 'thread', 'resource', 'session', 'main', 'active', now())",
    )
    .bind(binding_id)
    .bind(ORG)
    .bind(PROJECT)
    .bind(work_item_id)
    .execute(pool)
    .await?;
    sqlx::query(
        "INSERT INTO factory_pending_starts (id, org_id, factory_project_id, binding_id, \
         kickoff_key, message, status, attempts, claim_generation, available_at, lease_owner, \
         lease_expires_at, work_item_generation, observed_parent, attempt_ordinal, created_at, updated_at) \
         VALUES ($1::uuid, $2, $3, $4, 'kickoff', 'message', 'leased', 1, 7, now(), \
         'lease-owner', now() + interval '10 minutes', 1, 'abc123', 1, now(), now())",
    )
    .bind(pending_id)
    .bind(ORG)
    .bind(PROJECT)
    .bind(binding_id)
    .execute(pool)
    .await?;
    Ok(())
}

pub(super) fn identity(pending_start_id: &str, generation: i64, ordinal: i64) -> AttemptIdentity {
    AttemptIdentity {
        pending_start_id: pending_start_id.to_owned(),
        org_id: ORG.to_owned(),
        factory_project_id: PROJECT.to_owned(),
        work_item_id: ITEM.to_owned(),
        work_item_generation: generation,
        attempt_ordinal: ordinal,
        parent: Some("abc123".into()),
        lease_owner: "lease-owner".into(),
        claim_generation: 7,
    }
}

pub(super) async fn setup(
    pool: &PgPool,
    n: u64,
    limit: i64,
) -> Result<AttemptIdentity, Box<dyn Error>> {
    let pending_id = uuid(n);
    let binding_id = uuid(n + 1000);
    create_binding(pool, &pending_id, &binding_id, ITEM).await?;
    set_work_item_limit(pool, ORG, PROJECT, ITEM, limit).await?;
    Ok(identity(&pending_id, 1, 1))
}

pub(super) async fn schema_setup(pool: &PgPool) -> TestResult {
    sqlx::raw_sql(
        "CREATE TABLE factory_run_bindings (id uuid PRIMARY KEY, org_id text NOT NULL, \
         factory_project_id text NOT NULL, work_item_id text NOT NULL, role text NOT NULL, \
         thread_id text NOT NULL, resource_id text NOT NULL, session_id text NOT NULL, \
         branch text NOT NULL, status text NOT NULL, created_at timestamptz NOT NULL)",
    )
    .execute(pool)
    .await?;
    let mut tx = pool.begin().await?;
    scarlett_runtime::pg::work_item_funding::ensure_schema_in(&mut tx).await?;
    tx.commit().await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires a disposable local PostgreSQL database"]
async fn work_item_call_reservations_settle_once_and_hold_unknown_usage() -> TestResult {
    factory_schema::with_factory_pool("funding", |pool, _| async move {
        schema_setup(&pool).await?;
        let ident = setup(&pool, 1, 100).await?;
        reserve_initial_attempt(&pool, &ident, 100).await?;

        let ticket =
            reserve_next_call(&pool, &ident, 60, "provider", "model", "bill-scope").await?;
        assert_eq!(ticket.call_number, 1);
        assert_eq!(ticket.status, CallStatus::Held);
        let duplicate = reserve_call(&pool, &ident, 1, 60, "provider", "model", "bill-scope").await;
        assert!(matches!(
            duplicate,
            Err(FundingError::CallAlreadyReserved { .. })
        ));
        let first = settle_call(&pool, &ticket.ticket_id, 40).await?;
        assert_eq!(first.actual_microusd, 40);
        assert_eq!(first.refunded_microusd, 20);
        let repeated = settle_call(&pool, &ticket.ticket_id, 40).await?;
        assert_eq!(repeated, first);
        assert!(matches!(
            settle_call(&pool, &ticket.ticket_id, 41).await,
            Err(FundingError::SettlementConflict)
        ));

        let unknown =
            reserve_next_call(&pool, &ident, 20, "provider", "model", "bill-scope").await?;
        assert_eq!(unknown.call_number, 2);
        let unknown = mark_unknown(&pool, &unknown.ticket_id).await?;
        let second_concurrent =
            reserve_next_call(&pool, &ident, 5, "provider", "model", "bill-scope");
        let third_concurrent =
            reserve_next_call(&pool, &ident, 5, "provider", "model", "bill-scope");
        let (second_concurrent, third_concurrent) =
            tokio::join!(second_concurrent, third_concurrent);
        let mut allocated = [
            second_concurrent?.call_number,
            third_concurrent?.call_number,
        ];
        allocated.sort_unstable();
        assert_eq!(allocated, [3, 4]);
        assert_eq!(unknown.status, CallStatus::Unknown);
        assert!(matches!(
            release_retry(&pool, &ident).await,
            Err(FundingError::UnresolvedCalls)
        ));
        let ledger: (i64, i64) = sqlx::query_as(
            "SELECT reserved_microusd, spent_microusd FROM factory_work_item_funding \
             WHERE org_id=$1 AND factory_project_id=$2 AND work_item_id=$3",
        )
        .bind(ORG)
        .bind(PROJECT)
        .bind(ITEM)
        .fetch_one(&pool)
        .await?;
        assert_eq!(ledger, (60, 40));
        Ok(())
    })
    .await
}

#[tokio::test]
#[ignore = "requires a disposable local PostgreSQL database"]
async fn concurrent_attempt_reservations_never_overspend_shared_cap() -> TestResult {
    factory_schema::with_factory_pool("fundcap", |pool, _| async move {
        schema_setup(&pool).await?;
        let first = setup(&pool, 2, 100).await?;
        let mut second = first.clone();
        second.pending_start_id = uuid(3);
        create_binding(&pool, &second.pending_start_id, &uuid(1003), ITEM).await?;
        let barrier = Arc::new(Barrier::new(3));
        let p1 = pool.clone();
        let i1 = first.clone();
        let b1 = barrier.clone();
        let task1 = tokio::spawn(async move {
            b1.wait().await;
            reserve_initial_attempt(&p1, &i1, 70).await
        });
        let p2 = pool.clone();
        let i2 = second.clone();
        let b2 = barrier.clone();
        let task2 = tokio::spawn(async move {
            b2.wait().await;
            reserve_initial_attempt(&p2, &i2, 70).await
        });
        barrier.wait().await;
        let a = task1.await?;
        let b = task2.await?;
        assert_eq!(usize::from(a.is_ok()) + usize::from(b.is_ok()), 1);
        for error in [a.err(), b.err()].into_iter().flatten() {
            assert!(matches!(error, FundingError::InsufficientFunds { .. }));
        }
        let reserved: i64 = sqlx::query_scalar(
            "SELECT reserved_microusd FROM factory_work_item_funding \
             WHERE org_id=$1 AND factory_project_id=$2 AND work_item_id=$3",
        )
        .bind(ORG)
        .bind(PROJECT)
        .bind(ITEM)
        .fetch_one(&pool)
        .await?;
        assert_eq!(reserved, 70);
        Ok(())
    })
    .await
}

#[tokio::test]
#[ignore = "requires a disposable local PostgreSQL database"]
async fn stale_claim_and_over_limit_charges_do_not_mutate_funding() -> TestResult {
    factory_schema::with_factory_pool("fundfence", |pool, _| async move {
        schema_setup(&pool).await?;
        let ident = setup(&pool, 4, 100).await?;
        reserve_initial_attempt(&pool, &ident, 80).await?;
        let mut stale = ident.clone();
        stale.claim_generation = 6;
        assert!(matches!(
            reserve_call(&pool, &stale, 1, 20, "provider", "model", "bill-scope").await,
            Err(FundingError::LeaseConflict)
        ));
        let mut wrong_generation = ident.clone();
        wrong_generation.work_item_generation = 2;
        wrong_generation.attempt_ordinal = 2;
        assert!(matches!(
            reserve_initial_attempt(&pool, &wrong_generation, 20).await,
            Err(FundingError::LeaseConflict)
        ));
        let mut wrong_ordinal = ident.clone();
        wrong_ordinal.attempt_ordinal = 2;
        assert!(matches!(
            reserve_initial_attempt(&pool, &wrong_ordinal, 20).await,
            Err(FundingError::LeaseConflict)
        ));
        let mut wrong_parent = ident.clone();
        wrong_parent.parent = Some("wrong-parent".into());
        assert!(matches!(
            reserve_initial_attempt(&pool, &wrong_parent, 20).await,
            Err(FundingError::LeaseConflict)
        ));
        let ticket = reserve_call(&pool, &ident, 1, 20, "provider", "model", "bill-scope").await?;
        assert!(matches!(
            settle_call(&pool, &ticket.ticket_id, 21).await,
            Err(FundingError::SettlementConflict)
        ));
        let still_held: (i64, i64) = sqlx::query_as(
            "SELECT reserved_microusd, spent_microusd FROM factory_work_item_funding \
             WHERE org_id=$1 AND factory_project_id=$2 AND work_item_id=$3",
        )
        .bind(ORG)
        .bind(PROJECT)
        .bind(ITEM)
        .fetch_one(&pool)
        .await?;
        assert_eq!(still_held, (80, 0));
        assert!(matches!(
            release_retry(&pool, &ident).await,
            Err(FundingError::UnresolvedCalls)
        ));
        settle_call(&pool, &ticket.ticket_id, 0).await?;
        let released = release_retry(&pool, &ident).await?;
        assert_eq!(released.status, ReservationStatus::Released);
        sqlx::query(
            "UPDATE factory_pending_starts SET work_item_generation=2, observed_parent='def456', \
             attempt_ordinal=2 WHERE id=$1::uuid",
        )
        .bind(&ident.pending_start_id)
        .execute(&pool)
        .await?;
        let mut retry_previous = ident.clone();
        retry_previous.work_item_generation = 2;
        retry_previous.parent = Some("def456".into());
        retry_previous.attempt_ordinal = 2;
        reserve_retry(&pool, &retry_previous, 25).await?;
        let earlier_retry_call = reserve_next_call(
            &pool,
            &retry_previous,
            5,
            "provider",
            "model",
            "bill-scope",
        )
        .await?;
        assert_eq!(earlier_retry_call.call_number, 1);
        let call_before_reclaim = reserve_next_call(
            &pool,
            &retry_previous,
            5,
            "provider",
            "model",
            "bill-scope",
        )
        .await?;
        assert_eq!(call_before_reclaim.call_number, 2);
        sqlx::query("UPDATE factory_pending_starts SET lease_owner='next-owner', claim_generation=8 WHERE id=$1::uuid")
            .bind(&ident.pending_start_id)
            .execute(&pool)
            .await?;
        let mut retry_current = retry_previous.clone();
        retry_current.lease_owner = "next-owner".into();
        retry_current.claim_generation = 8;
        let adopted = adopt_current_retry(&pool, &retry_current).await?;
        assert_eq!(adopted.identity, retry_current);
        let adopted_again = adopt_current_retry(&pool, &retry_current).await?;
        assert!(matches!(
            reserve_next_call(&pool, &retry_previous, 5, "provider", "model", "bill-scope").await,
            Err(FundingError::LeaseConflict)
        ));
        let mut settle_tx = pool.begin().await?;
        let late_settlement = settle_call_in_for_attempt(
            &mut settle_tx,
            &retry_previous,
            &call_before_reclaim.ticket_id,
            2,
        )
        .await?;
        assert_eq!(late_settlement.actual_microusd, 2);
        settle_tx.commit().await?;
        assert_eq!(adopted_again, adopted);
        let stale_retry = {
            let mut stale = retry_current.clone();
            stale.lease_owner = "older-owner".into();
            stale.claim_generation = 7;
            stale
        };
        assert!(matches!(
            adopt_current_retry(&pool, &stale_retry).await,
            Err(FundingError::LeaseConflict)
        ));
        let wrong_parent = {
            let mut mismatch = retry_current.clone();
            mismatch.parent = Some("other-parent".into());
            mismatch
        };
        assert!(matches!(
            reserve_next_call(&pool, &wrong_parent, 5, "provider", "model", "bill-scope").await,
            Err(FundingError::LeaseConflict)
        ));
        let retry_call = reserve_next_call(
            &pool,
            &retry_current,
            10,
            "provider",
            "model",
            "bill-scope",
        )
        .await?;
        assert_eq!(retry_call.call_number, 3);
        assert_eq!(retry_call.identity, retry_current);
        let retry_call_again = reserve_next_call(
            &pool,
            &retry_current,
            5,
            "provider",
            "model",
            "bill-scope",
        )
        .await?;
        assert_eq!(retry_call_again.call_number, 4);
        let retry_ledger: (i64, i64) = sqlx::query_as(
            "SELECT reserved_microusd, spent_microusd FROM factory_work_item_funding \
             WHERE org_id=$1 AND factory_project_id=$2 AND work_item_id=$3",
        )
        .bind(ORG)
        .bind(PROJECT)
        .bind(ITEM)
        .fetch_one(&pool)
        .await?;
        assert_eq!(retry_ledger, (23, 2));
        let ticket_identity: (String, i64) = sqlx::query_as(
            "SELECT lease_owner, claim_generation FROM factory_work_item_funding_tickets \
             WHERE ticket_id=$1::uuid",
        )
        .bind(&call_before_reclaim.ticket_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(ticket_identity, ("lease-owner".into(), 7));
        let reservation_identity: (String, i64) = sqlx::query_as(
            "SELECT lease_owner, claim_generation FROM factory_work_item_funding_reservations \
             WHERE pending_start_id=$1::uuid AND work_item_generation=$2 AND attempt_ordinal=$3",
        )
        .bind(&retry_current.pending_start_id)
        .bind(retry_current.work_item_generation)
        .bind(retry_current.attempt_ordinal)
        .fetch_one(&pool)
        .await?;
        assert_eq!(reservation_identity, ("next-owner".into(), 8));
        let next_call_number: i64 = sqlx::query_scalar(
            "SELECT next_call_number FROM factory_work_item_funding_reservations \
             WHERE pending_start_id=$1::uuid AND work_item_generation=$2 AND attempt_ordinal=$3",
        )
        .bind(&retry_current.pending_start_id)
        .bind(retry_current.work_item_generation)
        .bind(retry_current.attempt_ordinal)
        .fetch_one(&pool)
        .await?;
        assert_eq!(next_call_number, 5);
        Ok(())
    })
    .await
}
