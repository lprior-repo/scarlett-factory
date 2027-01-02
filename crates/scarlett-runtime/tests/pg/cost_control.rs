use std::{error::Error, sync::Arc};

use jiff::Timestamp;
use scarlett_runtime::pg::{
    cost_approvals::{
        CostApproval, DispatchAuthorization, approve_approval,
        authorize_or_request_dispatch_in, list_approvals, requeue_approved_start, request_increase,
    },
    cost_control::{
        BudgetInput, CostBudget, CostError, DispatchCostContext, authorize_dispatch_in,
        create_budget, get_budget,
    },
    cost_provider_calls::release_attempt_grant_in,
    work_item_funding::{
        AttemptIdentity, CallStatus, FundingError, end_attempts_in, fund_attempt_with_cost_in,
        hold_dead_lease_tickets, mark_unknown_in, release_ended_attempts, reserve_next_call_in,
        reserve_retry_in, settle_call_in, set_work_item_limit,
    },
};
use sqlx::PgPool;
use tokio::sync::Barrier;
use uuid::Uuid;

use super::{factory_schema, work_item_funding};

const OWNER: &str = "owner";
const REQUESTER: &str = "requester";
const GRANT: i64 = 80;

type TestResult = Result<(), Box<dyn Error>>;

fn id(n: u64) -> Uuid {
    Uuid::parse_str(&work_item_funding::uuid(n)).expect("valid fixture uuid")
}

fn context(project: Uuid, approval_id: Uuid, at: Timestamp) -> DispatchCostContext<'static> {
    DispatchCostContext {
        project_id: project,
        role: "worker",
        tier: "mid",
        requested_by: REQUESTER,
        owner_id: OWNER,
        approval_id,
        provider: "test-provider",
        model: "test-model",
        grant_microusd: GRANT,
        at,
    }
}

async fn schema(pool: &PgPool) -> TestResult {
    work_item_funding::schema_setup(pool).await?;
    sqlx::raw_sql(
        "CREATE TABLE factory_projects (\
         id uuid PRIMARY KEY, org_id text NOT NULL, created_by text NOT NULL, \
         name text NOT NULL, created_at timestamptz NOT NULL, updated_at timestamptz NOT NULL)",
    )
    .execute(pool)
    .await?;
    sqlx::raw_sql(include_str!("../../../../migrations/0451-cost-controls.sql"))
        .execute(pool)
        .await?;
    sqlx::raw_sql(include_str!("../../../../migrations/0461-cost-approval-consumption.sql"))
        .execute(pool)
        .await?;
    sqlx::raw_sql(include_str!("../../../../migrations/0462-cost-dispatch-approval.sql"))
        .execute(pool)
        .await?;
    Ok(())
}

async fn seed_project(pool: &PgPool, n: u64) -> TestResult {
    sqlx::query(
        "INSERT INTO factory_projects (id,org_id,created_by,name,created_at,updated_at) \
         VALUES ($1,$2,$3,'cost fixture',now(),now())",
    )
    .bind(id(n))
    .bind(work_item_funding::ORG)
    .bind(OWNER)
    .execute(pool)
    .await?;
    Ok(())
}

async fn create_test_budget(pool: &PgPool, n: u64, project: Uuid, limit: i64) -> Result<CostBudget, CostError> {
    let mut tx = pool.begin().await?;
    let budget = create_budget(
        &mut tx,
        work_item_funding::ORG,
        project,
        &BudgetInput {
            id: id(n),
            owner_id: OWNER.into(),
            goal_id: None,
            tier: "mid".into(),
            unit: "microUsd".into(),
            period: "daily".into(),
            limit_amount: limit,
        },
        Timestamp::now(),
    )
    .await?;
    tx.commit().await?;
    Ok(budget)
}

async fn start(
    pool: &PgPool,
    n: u64,
    project: Uuid,
    item: &str,
    policy_limit: i64,
) -> Result<AttemptIdentity, Box<dyn Error>> {
    work_item_funding::create_binding(
        pool,
        &work_item_funding::uuid(n),
        &work_item_funding::uuid(n + 1000),
        item,
    )
    .await?;
    for table in ["factory_run_bindings", "factory_pending_starts"] {
        let key = if table == "factory_run_bindings" {
            work_item_funding::uuid(n + 1000)
        } else {
            work_item_funding::uuid(n)
        };
        sqlx::query(&format!(
            "UPDATE {table} SET factory_project_id=$2 WHERE id=$1::uuid"
        ))
        .bind(key)
        .bind(project.to_string())
        .execute(pool)
        .await?;
    }
    set_work_item_limit(
        pool,
        work_item_funding::ORG,
        &project.to_string(),
        item,
        policy_limit,
    )
    .await?;
    Ok(AttemptIdentity {
        factory_project_id: project.to_string(),
        work_item_id: item.into(),
        ..work_item_funding::identity(&work_item_funding::uuid(n), 1, 1)
    })
}

async fn authorize(
    pool: &PgPool,
    identity: &AttemptIdentity,
    project: Uuid,
    approval: Uuid,
    at: Timestamp,
) -> Result<(), FundingError> {
    let mut tx = pool.begin().await?;
    let result = authorize_dispatch_in(&mut tx, identity, context(project, approval, at)).await;
    match result {
        Ok(()) => {
            tx.commit().await?;
            Ok(())
        }
        Err(error) => {
            tx.rollback().await?;
            Err(error.into())
        }
    }
}

async fn funded(
    pool: &PgPool,
    identity: &AttemptIdentity,
    project: Uuid,
    approval: Uuid,
) -> Result<(), FundingError> {
    let mut tx = pool.begin().await?;
    reserve_retry_in(
        &mut tx,
        identity,
        GRANT,
        None,
    )
    .await?;
    authorize_dispatch_in(
        &mut tx,
        identity,
        context(project, approval, Timestamp::now()),
    )
    .await?;
    tx.commit().await?;
    Ok(())
}

async fn budget_snapshot(pool: &PgPool, project: Uuid, budget: Uuid) -> Result<CostBudget, CostError> {
    let mut tx = pool.begin().await?;
    let snapshot = get_budget(
        &mut tx,
        work_item_funding::ORG,
        project,
        budget,
        Timestamp::now(),
    )
    .await?;
    tx.rollback().await?;
    Ok(snapshot)
}

async fn end_start(pool: &PgPool, identity: &AttemptIdentity, status: &str) -> TestResult {
    let mut tx = pool.begin().await?;
    sqlx::query("UPDATE factory_pending_starts SET status=$2,lease_owner=NULL,lease_expires_at=NULL WHERE id=$1::uuid")
        .bind(&identity.pending_start_id)
        .bind(status)
        .execute(&mut *tx)
        .await?;
    end_attempts_in(&mut tx, &identity.pending_start_id).await?;
    tx.commit().await?;
    Ok(())
}

async fn approval(
    pool: &PgPool,
    identity: &AttemptIdentity,
    project: Uuid,
    requested_limit: i64,
    at: Timestamp,
) -> Result<CostApproval, CostError> {
    let mut tx = pool.begin().await?;
    let approval = request_increase(
        &mut tx,
        identity,
        context(project, Uuid::nil(), at),
        requested_limit,
        "provider retry needs more budget",
    )
    .await?;
    tx.commit().await?;
    Ok(approval)
}

async fn approve(
    pool: &PgPool,
    project: Uuid,
    approval: &CostApproval,
    key: &str,
) -> Result<(), CostError> {
    let mut tx = pool.begin().await?;
    approve_approval(
        &mut tx,
        work_item_funding::ORG,
        project,
        approval.approval_id,
        OWNER,
        approval.revision,
        key,
        "request-hash",
    )
    .await?;
    requeue_approved_start(&mut tx, work_item_funding::ORG, project, approval.approval_id).await?;
    tx.commit().await?;
    Ok(())
}

async fn fail_for_approval(pool: &PgPool, identity: &AttemptIdentity) -> TestResult {
    sqlx::query(
        "UPDATE factory_pending_starts SET status='failed',failure_code='cost_approval_required',\
         lease_owner=NULL,lease_expires_at=NULL WHERE id=$1::uuid",
    )
    .bind(&identity.pending_start_id)
    .execute(pool)
    .await?;
    Ok(())
}

async fn lease_again(pool: &PgPool, identity: &AttemptIdentity) -> TestResult {
    sqlx::query(
        "UPDATE factory_pending_starts SET status='leased',failure_code=NULL,last_error=NULL,\
         lease_owner='lease-owner',lease_expires_at=now()+interval '10 minutes',\
         claim_generation=claim_generation+1 WHERE id=$1::uuid",
    )
    .bind(&identity.pending_start_id)
    .execute(pool)
    .await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires a disposable local PostgreSQL database"]
async fn concurrent_starts_competing_for_the_last_budget_never_overspend() -> TestResult {
    factory_schema::with_factory_pool("costrace", |pool, _| async move {
        schema(&pool).await?;
        let project = id(1);
        seed_project(&pool, 1).await?;
        let budget = create_test_budget(&pool, 2, project, GRANT).await?;
        let first = start(&pool, 10, project, "race-a", 500).await?;
        let second = start(&pool, 20, project, "race-b", 500).await?;
        for identity in [&first, &second] {
            let mut tx = pool.begin().await?;
            reserve_retry_in(
                &mut tx,
                identity,
                GRANT,
                None,
            )
            .await?;
            tx.commit().await?;
        }
        let barrier = Arc::new(Barrier::new(3));
        let mut tasks = Vec::new();
        for identity in [first, second] {
            let pool = pool.clone();
            let barrier = barrier.clone();
            tasks.push(tokio::spawn(async move {
                barrier.wait().await;
                authorize(&pool, &identity, project, Uuid::nil(), Timestamp::now()).await
            }));
        }
        barrier.wait().await;
        let results = [tasks.remove(0).await?, tasks.remove(0).await?];
        assert_eq!(results.iter().filter(|result| result.is_ok()).count(), 1);
        assert!(results.iter().any(|result| matches!(
            result,
            Err(FundingError::CostControl(CostError::LimitExceeded))
        )));
        let snapshot = budget_snapshot(&pool, project, budget.id).await?;
        assert_eq!(snapshot.reserved, GRANT);
        assert_eq!(snapshot.spent, Some(0));
        assert_eq!(snapshot.remaining, Some(0));
        let grants: i64 = sqlx::query_scalar(
            "SELECT count(*)::bigint FROM factory_cost_attempt_grants WHERE budget_id=$1",
        )
        .bind(budget.id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(grants, 1);
        Ok(())
    })
    .await
}

#[tokio::test]
#[ignore = "requires a disposable local PostgreSQL database"]
async fn pre_provider_failure_releases_the_cost_grant() -> TestResult {
    factory_schema::with_factory_pool("costprefail", |pool, _| async move {
        schema(&pool).await?;
        let project = id(1);
        seed_project(&pool, 1).await?;
        let budget = create_test_budget(&pool, 2, project, 200).await?;
        let identity = start(&pool, 10, project, "pre-failure", 500).await?;
        funded(&pool, &identity, project, Uuid::nil()).await?;
        assert_eq!(budget_snapshot(&pool, project, budget.id).await?.reserved, GRANT);
        end_start(&pool, &identity, "failed").await?;
        let snapshot = budget_snapshot(&pool, project, budget.id).await?;
        assert_eq!(snapshot.reserved, 0);
        assert_eq!(snapshot.spent, Some(0));
        assert_eq!(snapshot.remaining, Some(200));
        Ok(())
    })
    .await
}

#[tokio::test]
#[ignore = "requires a disposable local PostgreSQL database"]
async fn post_provider_failure_settles_actual_usage_before_releasing_the_grant() -> TestResult {
    factory_schema::with_factory_pool("costpostfail", |pool, _| async move {
        schema(&pool).await?;
        let project = id(1);
        seed_project(&pool, 1).await?;
        let budget = create_test_budget(&pool, 2, project, 200).await?;
        let identity = start(&pool, 10, project, "post-failure", 500).await?;
        funded(&pool, &identity, project, Uuid::nil()).await?;
        let ticket = {
            let mut tx = pool.begin().await?;
            let ticket = reserve_next_call_in(
                &mut tx,
                &identity,
                50,
                "provider",
                "model",
                "scope",
            )
            .await?;
            tx.commit().await?;
            ticket
        };
        {
            let mut tx = pool.begin().await?;
            let settlement = settle_call_in(&mut tx, &ticket.ticket_id, 30).await?;
            assert_eq!(settlement.actual_microusd, 30);
            tx.commit().await?;
        }
        end_start(&pool, &identity, "failed").await?;
        let snapshot = budget_snapshot(&pool, project, budget.id).await?;
        assert_eq!(snapshot.spent, Some(30));
        assert_eq!(snapshot.reserved, 0);
        assert_eq!(snapshot.remaining, Some(170));
        let cost_call: (String, i64) = sqlx::query_as(
            "SELECT state,actual FROM factory_cost_calls WHERE external_reference=$1",
        )
        .bind(&ticket.ticket_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(cost_call, ("settled".into(), 30));
        Ok(())
    })
    .await
}

#[tokio::test]
#[ignore = "requires a disposable local PostgreSQL database"]
async fn unknown_cost_stays_reserved_and_visible_after_attempt_release() -> TestResult {
    factory_schema::with_factory_pool("costunknown", |pool, _| async move {
        schema(&pool).await?;
        let project = id(1);
        seed_project(&pool, 1).await?;
        let budget = create_test_budget(&pool, 2, project, 200).await?;
        let identity = start(&pool, 10, project, "unknown-cost", 500).await?;
        funded(&pool, &identity, project, Uuid::nil()).await?;
        let ticket = {
            let mut tx = pool.begin().await?;
            let ticket = reserve_next_call_in(
                &mut tx,
                &identity,
                50,
                "provider",
                "model",
                "scope",
            )
            .await?;
            tx.commit().await?;
            ticket
        };
        {
            let mut tx = pool.begin().await?;
            let unknown = mark_unknown_in(&mut tx, &ticket.ticket_id, Some("provider lost reply"))
                .await?;
            assert_eq!(unknown.status, CallStatus::Unknown);
            tx.commit().await?;
        }
        end_start(&pool, &identity, "failed").await?;
        let snapshot = budget_snapshot(&pool, project, budget.id).await?;
        assert_eq!(snapshot.reserved, 50);
        assert_eq!(snapshot.spent, None);
        assert_eq!(snapshot.remaining, None);
        assert_eq!(snapshot.state, "unknown");
        let mut tx = pool.begin().await?;
        release_attempt_grant_in(
            &mut tx,
            &identity.pending_start_id,
            identity.work_item_generation,
            identity.attempt_ordinal,
            0,
        )
        .await?;
        tx.commit().await?;
        assert_eq!(budget_snapshot(&pool, project, budget.id).await?.reserved, 50);
        let cost_call: (String, Option<i64>) = sqlx::query_as(
            "SELECT state,actual FROM factory_cost_calls WHERE external_reference=$1",
        )
        .bind(&ticket.ticket_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(cost_call, ("expired".into(), None));
        Ok(())
    })
    .await
}

#[tokio::test]
#[ignore = "requires a disposable local PostgreSQL database"]
async fn crash_recovery_preserves_the_call_and_never_double_charges_it() -> TestResult {
    factory_schema::with_factory_pool("costcrash", |pool, _| async move {
        schema(&pool).await?;
        let project = id(1);
        seed_project(&pool, 1).await?;
        let budget = create_test_budget(&pool, 2, project, 300).await?;
        let crashed = start(&pool, 10, project, "crash-a", 500).await?;
        funded(&pool, &crashed, project, Uuid::nil()).await?;
        let ticket = {
            let mut tx = pool.begin().await?;
            let ticket = reserve_next_call_in(
                &mut tx,
                &crashed,
                50,
                "provider",
                "model",
                "scope",
            )
            .await?;
            tx.commit().await?;
            ticket
        };
        sqlx::query(
            "UPDATE factory_pending_starts SET status='failed',lease_owner=NULL,lease_expires_at=NULL\
             WHERE id=$1::uuid",
        )
        .bind(&crashed.pending_start_id)
        .execute(&pool)
        .await?;
        assert_eq!(hold_dead_lease_tickets(&pool, 10).await?, 1);
        assert_eq!(release_ended_attempts(&pool, 10).await?, 1);
        assert_eq!(release_ended_attempts(&pool, 10).await?, 0);
        let next = start(&pool, 20, project, "crash-b", 500).await?;
        funded(&pool, &next, project, Uuid::nil()).await?;
        let snapshot = budget_snapshot(&pool, project, budget.id).await?;
        assert_eq!(snapshot.reserved, GRANT + 50);
        assert_eq!(snapshot.spent, Some(0));
        for _ in 0..2 {
            let mut tx = pool.begin().await?;
            settle_call_in(&mut tx, &ticket.ticket_id, 20).await?;
            tx.commit().await?;
        }
        let snapshot = budget_snapshot(&pool, project, budget.id).await?;
        assert_eq!(snapshot.spent, Some(20));
        assert_eq!(snapshot.reserved, GRANT);
        let charged: i64 = sqlx::query_scalar(
            "SELECT COALESCE(sum(actual),0)::bigint FROM factory_cost_calls \
             WHERE external_reference=$1 AND state='settled'",
        )
        .bind(&ticket.ticket_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(charged, 20);
        Ok(())
    })
    .await
}

async fn approved_start(
    pool: &PgPool,
    n: u64,
    project: Uuid,
    budget: Uuid,
) -> Result<(AttemptIdentity, CostApproval), Box<dyn Error>> {
    let identity = start(pool, n, project, &format!("approval-{n}"), 500).await?;
    funded(pool, &identity, project, Uuid::nil()).await?;
    let pending = approval(pool, &identity, project, 200, Timestamp::now()).await?;
    assert_eq!(pending.budget_id, budget);
    assert_eq!(pending.status, "pending");
    fail_for_approval(pool, &identity).await?;
    approve(pool, project, &pending, &format!("approve-{n}")).await?;
    let requeued: (String, i64) = sqlx::query_as(
        "SELECT status,attempts::bigint FROM factory_pending_starts WHERE id=$1::uuid",
    )
    .bind(&identity.pending_start_id)
    .fetch_one(pool)
    .await?;
    assert_eq!(requeued, ("retry".into(), 0));
    lease_again(pool, &identity).await?;
    let mut identity = identity;
    identity.claim_generation += 1;
    Ok((identity, pending))
}

#[tokio::test]
#[ignore = "requires a disposable local PostgreSQL database"]
async fn an_approval_is_consumed_once_and_cannot_be_reused() -> TestResult {
    factory_schema::with_factory_pool("costreuse", |pool, _| async move {
        schema(&pool).await?;
        let project = id(1);
        seed_project(&pool, 1).await?;
        let budget = create_test_budget(&pool, 2, project, GRANT).await?;
        let (identity, pending) = approved_start(&pool, 10, project, budget.id).await?;
        let at = Timestamp::now();
        let consumed = {
            let mut tx = pool.begin().await?;
            let consumed = fund_attempt_with_cost_in(
                &mut tx,
                &identity,
                2,
                3,
                GRANT,
                None,
                Some(context(project, pending.approval_id, at)),
            )
            .await?;
            tx.commit().await?;
            consumed
        };
        assert_eq!(consumed.attempt_ordinal, 2);
        let snapshot = budget_snapshot(&pool, project, budget.id).await?;
        assert_eq!(snapshot.reserved, GRANT);
        let mut tx = pool.begin().await?;
        let reused = fund_attempt_with_cost_in(
            &mut tx,
            &consumed,
            3,
            3,
            GRANT,
            None,
            Some(context(project, pending.approval_id, at)),
        )
        .await;
        assert!(matches!(
            reused,
            Err(FundingError::CostControl(CostError::AlreadyDecided))
        ));
        tx.rollback().await?;
        let consumptions: i64 = sqlx::query_scalar(
            "SELECT count(*)::bigint FROM factory_cost_approval_consumptions WHERE approval_id=$1",
        )
        .bind(pending.approval_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(consumptions, 1);
        Ok(())
    })
    .await
}

#[tokio::test]
#[ignore = "requires a disposable local PostgreSQL database"]
async fn an_expired_approval_cannot_authorize_a_start() -> TestResult {
    factory_schema::with_factory_pool("costexpired", |pool, _| async move {
        schema(&pool).await?;
        let project = id(1);
        seed_project(&pool, 1).await?;
        let budget = create_test_budget(&pool, 2, project, GRANT).await?;
        let (identity, pending) = approved_start(&pool, 10, project, budget.id).await?;
        let expired = pending.expires_at;
        let mut tx = pool.begin().await?;
        let rejected = fund_attempt_with_cost_in(
            &mut tx,
            &identity,
            2,
            3,
            GRANT,
            None,
            Some(context(project, pending.approval_id, expired)),
        )
        .await;
        assert!(matches!(
            rejected,
            Err(FundingError::CostControl(CostError::Expired))
        ));
        tx.rollback().await?;
        let consumptions: i64 = sqlx::query_scalar(
            "SELECT count(*)::bigint FROM factory_cost_approval_consumptions WHERE approval_id=$1",
        )
        .bind(pending.approval_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(consumptions, 0);
        assert_eq!(budget_snapshot(&pool, project, budget.id).await?.reserved, GRANT);
        Ok(())
    })
    .await
}

#[tokio::test]
#[ignore = "requires a disposable local PostgreSQL database"]
async fn another_projects_budget_and_approval_are_not_found() -> TestResult {
    factory_schema::with_factory_pool("costscope", |pool, _| async move {
        schema(&pool).await?;
        let own = id(1);
        let other = id(2);
        seed_project(&pool, 1).await?;
        seed_project(&pool, 2).await?;
        let other_budget = create_test_budget(&pool, 3, other, GRANT).await?;
        create_test_budget(&pool, 4, own, 500).await?;
        let (_, pending) = approved_start(&pool, 10, other, other_budget.id).await?;
        let at = Timestamp::now();
        let local = start(&pool, 20, own, "local-start", 500).await?;
        {
            let mut tx = pool.begin().await?;
            reserve_retry_in(
                &mut tx,
                &local,
                GRANT,
                None,
            )
            .await?;
            tx.commit().await?;
        }
        assert!(matches!(
            authorize(&pool, &local, own, pending.approval_id, at).await,
            Err(FundingError::CostControl(CostError::NotFound))
        ));
        let mut tx = pool.begin().await?;
        let wrong_project = approve_approval(
            &mut tx,
            work_item_funding::ORG,
            own,
            pending.approval_id,
            OWNER,
            pending.revision + 1,
            "wrong-project",
            "request-hash",
        )
        .await;
        assert!(matches!(wrong_project, Err(CostError::NotFound)));
        tx.rollback().await?;
        let mut tx = pool.begin().await?;
        let foreign_budget = get_budget(
            &mut tx,
            work_item_funding::ORG,
            own,
            other_budget.id,
            at,
        )
        .await;
        assert!(matches!(foreign_budget, Err(CostError::NotFound)));
        tx.rollback().await?;
        let consumptions: i64 = sqlx::query_scalar(
            "SELECT count(*)::bigint FROM factory_cost_approval_consumptions WHERE approval_id=$1",
        )
        .bind(pending.approval_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(consumptions, 0);
        Ok(())
    })
    .await
}

#[tokio::test]
#[ignore = "requires a disposable local PostgreSQL database"]
async fn concurrent_approval_requests_share_one_pending_start() -> TestResult {
    factory_schema::with_factory_pool("costapprovalrace", |pool, _| async move {
        schema(&pool).await?;
        let project = id(1);
        seed_project(&pool, 1).await?;
        create_test_budget(&pool, 2, project, GRANT).await?;
        let identity = start(&pool, 10, project, "approval-race", 500).await?;
        funded(&pool, &identity, project, Uuid::nil()).await?;
        let barrier = Arc::new(Barrier::new(3));
        let mut tasks = Vec::new();
        for _ in 0..2 {
            let pool = pool.clone();
            let identity = identity.clone();
            let barrier = barrier.clone();
            tasks.push(tokio::spawn(async move {
                barrier.wait().await;
                approval(&pool, &identity, project, 200, Timestamp::now()).await
            }));
        }
        barrier.wait().await;
        let first = tasks.remove(0).await??;
        let second = tasks.remove(0).await??;
        assert_eq!(first.approval_id, second.approval_id);
        let pending: i64 = sqlx::query_scalar(
            "SELECT count(*)::bigint FROM factory_cost_approvals \
             WHERE pending_start_id=$1::uuid",
        )
        .bind(&identity.pending_start_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(pending, 1);
        Ok(())
    })
    .await
}
