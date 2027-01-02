use std::error::Error;

use jiff::Timestamp;
use scarlett_runtime::pg::{
    cost_control::{
        BudgetInput, CostBudget, DispatchCostContext, authorize_dispatch_in, create_budget,
        get_budget,
    },
    cost_recovery::{CallCancellation, CallRecovery, cancel_call, recover_next_call},
    work_item_funding::{
        AttemptIdentity, FundingError, end_attempts_in, fund_attempt_in, mark_unknown,
        reserve_initial_attempt, reserve_next_call, reserve_next_call_in,
        reserve_retry_in, set_work_item_limit, settle_call,
    },
};
use sqlx::PgPool;
use uuid::Uuid;

use super::{factory_schema, work_item_funding};

type TestResult = Result<(), Box<dyn Error>>;

const ORG: &str = work_item_funding::ORG;
const PROJECT: &str = work_item_funding::PROJECT;
const ITEM: &str = work_item_funding::ITEM;

async fn schema(pool: &PgPool) -> TestResult {
    work_item_funding::schema_setup(pool).await
}

async fn setup(pool: &PgPool, n: u64, limit: i64) -> Result<AttemptIdentity, Box<dyn Error>> {
    work_item_funding::setup(pool, n, limit).await
}

async fn ledger(pool: &PgPool) -> Result<(i64, i64), sqlx::Error> {
    sqlx::query_as(
        "SELECT reserved_microusd, spent_microusd FROM factory_work_item_funding \
         WHERE org_id=$1 AND factory_project_id=$2 AND work_item_id=$3",
    )
    .bind(ORG)
    .bind(PROJECT)
    .bind(ITEM)
    .fetch_one(pool)
    .await
}

async fn reservation(
    pool: &PgPool,
    identity: &AttemptIdentity,
) -> Result<(i64, i64, String), sqlx::Error> {
    sqlx::query_as(
        "SELECT granted_microusd, remaining_microusd, status \
         FROM factory_work_item_funding_reservations \
         WHERE pending_start_id=$1::uuid AND work_item_generation=$2 AND attempt_ordinal=$3",
    )
    .bind(&identity.pending_start_id)
    .bind(identity.work_item_generation)
    .bind(identity.attempt_ordinal)
    .fetch_one(pool)
    .await
}

#[tokio::test]
#[ignore = "requires a disposable local PostgreSQL database"]
async fn crash_after_call_commit_adopts_the_same_ticket_without_double_reservation() -> TestResult {
    factory_schema::with_factory_pool("recovercall", |pool, _| async move {
        schema(&pool).await?;
        let identity = setup(&pool, 1, 200).await?;
        reserve_initial_attempt(&pool, &identity, 100).await?;
        let ticket = reserve_next_call(&pool, &identity, 60, "provider", "model", "scope").await?;
        let mut restarted = identity.clone();
        restarted.lease_owner = "restart-owner".into();
        restarted.claim_generation = 8;
        sqlx::query(
            "UPDATE factory_pending_starts SET lease_owner='restart-owner', claim_generation=8 \
             WHERE id=$1::uuid",
        )
        .bind(&identity.pending_start_id)
        .execute(&pool)
        .await?;
        for _ in 0..2 {
            match recover_next_call(
                &pool,
                &restarted,
                60,
                "provider",
                "model",
                "scope",
            )
            .await?
            {
                CallRecovery::Existing(recovered) => assert_eq!(recovered.ticket_id, ticket.ticket_id),
                CallRecovery::Reserved(_) => panic!("committed call was reserved twice"),
            }
        }
        assert_eq!(reservation(&pool, &restarted).await?, (100, 40, "reserved".into()));
        assert_eq!(ledger(&pool).await?, (100, 0));
        let tickets: i64 = sqlx::query_scalar(
            "SELECT count(*)::bigint FROM factory_work_item_funding_tickets \
             WHERE pending_start_id=$1::uuid",
        )
        .bind(&identity.pending_start_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(tickets, 1);
        assert!(matches!(
            recover_next_call(&pool, &restarted, 0, "provider", "model", "scope").await,
            Err(FundingError::InvalidAmount)
        ));
        assert!(matches!(
            recover_next_call(&pool, &restarted, 30, "provider", "model", "scope").await,
            Err(FundingError::TicketConflict)
        ));
        assert!(matches!(
            recover_next_call(&pool, &restarted, 60, "other", "model", "scope").await,
            Err(FundingError::TicketConflict)
        ));
        assert_eq!(reservation(&pool, &restarted).await?, (100, 40, "reserved".into()));
        assert_eq!(ledger(&pool).await?, (100, 0));
        let settled = settle_call(&pool, &ticket.ticket_id, 25).await?;
        assert_eq!(settled.refunded_microusd, 35);
        match recover_next_call(&pool, &restarted, 30, "provider", "model", "scope").await? {
            CallRecovery::Reserved(next) => assert_eq!(next.call_number, 2),
            CallRecovery::Existing(_) => panic!("settled call was adopted"),
        }
        assert_eq!(reservation(&pool, &restarted).await?, (100, 45, "reserved".into()));
        assert_eq!(ledger(&pool).await?, (75, 25));
        Ok(())
    })
    .await
}

#[tokio::test]
#[ignore = "requires a disposable local PostgreSQL database"]
async fn newer_retry_ends_the_old_grant_before_reserving_its_own() -> TestResult {
    factory_schema::with_factory_pool("recoverretry", |pool, _| async move {
        schema(&pool).await?;
        let identity = setup(&pool, 2, 200).await?;
        reserve_initial_attempt(&pool, &identity, 100).await?;
        let ticket = reserve_next_call(&pool, &identity, 60, "provider", "model", "scope").await?;
        let retry = {
            let mut tx = pool.begin().await?;
            let retry = fund_attempt_in(&mut tx, &identity, 2, 3, 80, None).await?;
            tx.commit().await?;
            retry
        };
        assert_eq!(retry.work_item_generation, 2);
        assert_eq!(reservation(&pool, &identity).await?, (100, 0, "released".into()));
        assert_eq!(reservation(&pool, &retry).await?, (80, 80, "reserved".into()));
        assert_eq!(ledger(&pool).await?, (140, 0));
        let old_status: String = sqlx::query_scalar(
            "SELECT status FROM factory_work_item_funding_tickets WHERE ticket_id=$1::uuid",
        )
        .bind(&ticket.ticket_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(old_status, "held");
        let mut tx = pool.begin().await?;
        sqlx::query(
            "UPDATE factory_pending_starts SET status='failed', lease_owner=NULL, \
             lease_expires_at=NULL WHERE id=$1::uuid",
        )
        .bind(&retry.pending_start_id)
        .execute(&mut *tx)
        .await?;
        end_attempts_in(&mut tx, &retry.pending_start_id).await?;
        tx.commit().await?;
        assert_eq!(reservation(&pool, &retry).await?, (80, 0, "released".into()));
        assert_eq!(ledger(&pool).await?, (60, 0));
        settle_call(&pool, &ticket.ticket_id, 10).await?;
        assert_eq!(ledger(&pool).await?, (0, 10));
        Ok(())
    })
    .await
}

#[tokio::test]
#[ignore = "requires a disposable local PostgreSQL database"]
async fn zero_grants_and_caps_are_refused_without_changing_funding() -> TestResult {
    factory_schema::with_factory_pool("recoverzero", |pool, _| async move {
        schema(&pool).await?;
        let identity = setup(&pool, 3, 100).await?;
        let mut tx = pool.begin().await?;
        let zero_grant = reserve_retry_in(&mut tx, &identity, 0, None).await;
        assert!(matches!(zero_grant, Err(FundingError::InvalidAmount)));
        tx.rollback().await?;
        reserve_initial_attempt(&pool, &identity, 100).await?;
        let zero_cap = recover_next_call(&pool, &identity, 0, "provider", "model", "scope").await;
        assert!(matches!(zero_cap, Err(FundingError::InvalidAmount)));
        assert_eq!(reservation(&pool, &identity).await?, (100, 100, "reserved".into()));
        assert_eq!(ledger(&pool).await?, (100, 0));
        let tickets: i64 = sqlx::query_scalar(
            "SELECT count(*)::bigint FROM factory_work_item_funding_tickets \
             WHERE pending_start_id=$1::uuid",
        )
        .bind(&identity.pending_start_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(tickets, 0);
        Ok(())
    })
    .await
}

#[tokio::test]
#[ignore = "requires a disposable local PostgreSQL database"]
async fn only_known_unsent_or_rejected_calls_release_their_caps() -> TestResult {
    factory_schema::with_factory_pool("recovercancel", |pool, _| async move {
        schema(&pool).await?;
        let identity = setup(&pool, 4, 200).await?;
        reserve_initial_attempt(&pool, &identity, 100).await?;
        let unsent = reserve_next_call(&pool, &identity, 40, "provider", "model", "scope").await?;
        let cancelled = cancel_call(&pool, &unsent.ticket_id, CallCancellation::NotSent).await?;
        assert_eq!(cancelled.actual_microusd, 0);
        assert_eq!(cancelled.refunded_microusd, 40);
        assert_eq!(reservation(&pool, &identity).await?, (100, 100, "reserved".into()));
        assert_eq!(ledger(&pool).await?, (100, 0));
        let rejected = reserve_next_call(&pool, &identity, 30, "provider", "model", "scope").await?;
        cancel_call(
            &pool,
            &rejected.ticket_id,
            CallCancellation::ProviderRejected(429),
        )
        .await?;
        assert_eq!(reservation(&pool, &identity).await?, (100, 100, "reserved".into()));
        let unknown = reserve_next_call(&pool, &identity, 20, "provider", "model", "scope").await?;
        mark_unknown(&pool, &unknown.ticket_id).await?;
        assert!(matches!(
            cancel_call(&pool, &unknown.ticket_id, CallCancellation::NotSent).await,
            Err(FundingError::UnresolvedCalls)
        ));
        let held = reserve_next_call(&pool, &identity, 10, "provider", "model", "scope").await?;
        assert!(matches!(
            cancel_call(&pool, &held.ticket_id, CallCancellation::ProviderRejected(503)).await,
            Err(FundingError::UnresolvedCalls)
        ));
        assert_eq!(reservation(&pool, &identity).await?, (100, 70, "reserved".into()));
        assert_eq!(ledger(&pool).await?, (100, 0));
        Ok(())
    })
    .await
}

#[tokio::test]
#[ignore = "requires a disposable local PostgreSQL database"]
async fn terminal_cleanup_preserves_possibly_outbound_call_caps() -> TestResult {
    factory_schema::with_factory_pool("recovercleanup", |pool, _| async move {
        schema(&pool).await?;
        let identity = setup(&pool, 5, 200).await?;
        reserve_initial_attempt(&pool, &identity, 100).await?;
        let held = reserve_next_call(&pool, &identity, 40, "provider", "model", "scope").await?;
        let unknown = reserve_next_call(&pool, &identity, 20, "provider", "model", "scope").await?;
        mark_unknown(&pool, &unknown.ticket_id).await?;
        let mut tx = pool.begin().await?;
        sqlx::query(
            "UPDATE factory_pending_starts SET status='failed', lease_owner=NULL, \
             lease_expires_at=NULL WHERE id=$1::uuid",
        )
        .bind(&identity.pending_start_id)
        .execute(&mut *tx)
        .await?;
        assert_eq!(end_attempts_in(&mut tx, &identity.pending_start_id).await?, 1);
        tx.commit().await?;
        assert_eq!(reservation(&pool, &identity).await?, (100, 0, "released".into()));
        assert_eq!(ledger(&pool).await?, (60, 0));
        for (ticket, expected) in [(&held, "held"), (&unknown, "unknown")] {
            let status: String = sqlx::query_scalar(
                "SELECT status FROM factory_work_item_funding_tickets WHERE ticket_id=$1::uuid",
            )
            .bind(&ticket.ticket_id)
            .fetch_one(&pool)
            .await?;
            assert_eq!(status, expected);
        }
        cancel_call(&pool, &held.ticket_id, CallCancellation::NotSent).await?;
        assert_eq!(ledger(&pool).await?, (20, 0));
        settle_call(&pool, &unknown.ticket_id, 5).await?;
        assert_eq!(ledger(&pool).await?, (0, 5));
        Ok(())
    })
    .await
}

fn cost_id(n: u64) -> Uuid {
    Uuid::parse_str(&work_item_funding::uuid(n)).expect("valid fixture uuid")
}

async fn cost_schema(pool: &PgPool) -> TestResult {
    work_item_funding::schema_setup(pool).await?;
    sqlx::raw_sql(
        "CREATE TABLE projects (\
         id uuid PRIMARY KEY, org_id text NOT NULL, created_by text NOT NULL, \
         name text NOT NULL, created_at timestamptz NOT NULL, updated_at timestamptz NOT NULL)",
    )
    .execute(pool)
    .await?;
    sqlx::raw_sql(include_str!("../../../../migrations/0451-cost-controls.sql"))
        .execute(pool)
        .await?;
    sqlx::raw_sql(include_str!("../../../../migrations/0560-budget-revisions.sql"))
        .execute(pool)
        .await?;
    sqlx::raw_sql(include_str!("../../../../migrations/0462-cost-dispatch-approval.sql"))
        .execute(pool)
        .await?;
    sqlx::raw_sql(include_str!("../../../../migrations/0620-budget-nodes.sql")).execute(pool).await?;
    sqlx::raw_sql("CREATE TABLE factory_board_items (id uuid,org_id text,factory_project_id text,work_item_id text,metadata jsonb)").execute(pool).await?;
    Ok(())
}

async fn counted_start(pool: &PgPool, budget_limit: i64) -> Result<(AttemptIdentity, Uuid), Box<dyn Error>> {
    let project = cost_id(2001);
    sqlx::query(
        "INSERT INTO projects (id,org_id,created_by,name,created_at,updated_at) \
         VALUES ($1,$2,'owner','counted fixture',now(),now())",
    )
    .bind(project)
    .bind(ORG)
    .execute(pool)
    .await?;
    let mut tx = pool.begin().await?;
    create_budget(
        &mut tx,
        ORG,
        project,
        &BudgetInput {
            id: cost_id(2002),
            owner_id: "owner".into(),
            goal_id: None,
            tier: "mid".into(),
            unit: "calls".into(),
            period: "daily".into(),
            limit_amount: budget_limit,
        },
        Timestamp::now(),
    )
    .await?;
    tx.commit().await?;
    work_item_funding::create_binding(pool, &work_item_funding::uuid(2010), &work_item_funding::uuid(3010), ITEM)
        .await?;
    for table in ["factory_run_bindings", "factory_pending_starts"] {
        let key = if table == "factory_run_bindings" {
            work_item_funding::uuid(3010)
        } else {
            work_item_funding::uuid(2010)
        };
        sqlx::query(&format!("UPDATE {table} SET factory_project_id=$2 WHERE id=$1::uuid"))
            .bind(key)
            .bind(project.to_string())
            .execute(pool)
            .await?;
    }
    set_work_item_limit(pool, ORG, &project.to_string(), ITEM, 500).await?;
    let identity = AttemptIdentity {
        factory_project_id: project.to_string(),
        work_item_id: ITEM.into(),
        ..work_item_funding::identity(&work_item_funding::uuid(2010), 1, 1)
    };
    let mut tx = pool.begin().await?;
    reserve_retry_in(&mut tx, &identity, 80, None).await?;
    authorize_dispatch_in(
        &mut tx,
        &identity,
        DispatchCostContext {
            project_id: project,
            role: "worker",
            tier: "mid",
            requested_by: "requester",
            owner_id: "owner",
            approval_id: Uuid::nil(),
            provider: "provider",
            model: "model",
            grant_microusd: 80,
            at: Timestamp::now(),
        },
    )
    .await?;
    tx.commit().await?;
    Ok((identity, project))
}

async fn counted_budget(pool: &PgPool, project: Uuid) -> Result<CostBudget, Box<dyn Error>> {
    let mut tx = pool.begin().await?;
    let budget = get_budget(&mut tx, ORG, project, cost_id(2002), Timestamp::now()).await?;
    tx.rollback().await?;
    Ok(budget)
}

#[tokio::test]
#[ignore = "requires a disposable local PostgreSQL database"]
async fn counted_cost_cap_is_released_only_for_a_known_unsent_call() -> TestResult {
    factory_schema::with_factory_pool("recovercounted", |pool, _| async move {
        cost_schema(&pool).await?;
        let (identity, project) = counted_start(&pool, 3).await?;
        let unsent = {
            let mut tx = pool.begin().await?;
            let ticket = reserve_next_call_in(&mut tx, &identity, 40, "provider", "model", "scope").await?;
            tx.commit().await?;
            ticket
        };
        assert_eq!(counted_budget(&pool, project).await?.reserved, 1);
        cancel_call(&pool, &unsent.ticket_id, CallCancellation::NotSent).await?;
        let released = counted_budget(&pool, project).await?;
        assert_eq!(released.reserved, 0);
        assert_eq!(released.spent, Some(0));
        assert_eq!(released.remaining, Some(3));
        let cost_call: (String, i64) = sqlx::query_as(
            "SELECT state,actual FROM factory_cost_calls WHERE external_reference=$1",
        )
        .bind(&unsent.ticket_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(cost_call, ("released".into(), 0));
        let unknown = reserve_next_call(&pool, &identity, 20, "provider", "model", "scope").await?;
        mark_unknown(&pool, &unknown.ticket_id).await?;
        assert!(matches!(
            cancel_call(&pool, &unknown.ticket_id, CallCancellation::NotSent).await,
            Err(FundingError::UnresolvedCalls)
        ));
        let mut tx = pool.begin().await?;
        sqlx::query(
            "UPDATE factory_pending_starts SET status='failed', lease_owner=NULL, \
             lease_expires_at=NULL WHERE id=$1::uuid",
        )
        .bind(&identity.pending_start_id)
        .execute(&mut *tx)
        .await?;
        end_attempts_in(&mut tx, &identity.pending_start_id).await?;
        tx.commit().await?;
        let held = counted_budget(&pool, project).await?;
        assert_eq!(held.reserved, 1);
        assert_eq!(held.state, "unknown");
        assert_eq!(held.remaining, None);
        let unknown_cost: String = sqlx::query_scalar(
            "SELECT state FROM factory_cost_calls WHERE external_reference=$1",
        )
        .bind(&unknown.ticket_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(unknown_cost, "expired");
        assert!(matches!(
            cancel_call(&pool, &unknown.ticket_id, CallCancellation::NotSent).await,
            Err(FundingError::UnresolvedCalls)
        ));
        assert_eq!(counted_budget(&pool, project).await?.reserved, 1);
        Ok(())
    })
    .await
}
