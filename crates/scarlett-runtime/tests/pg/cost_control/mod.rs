mod approvals;
mod budget_history;
mod migration_upgrade;
mod product_calls;

use std::{error::Error, sync::Arc};

use chrono::Duration;
use jiff::Timestamp;
use scarlett_runtime::pg::{
    cost_approvals::{
        CostApproval, approve_approval, requeue_approved_start, request_increase,
    },
    cost_control::{
        BudgetInput, BudgetSnapshot, CostBudget, CostError, DispatchCostContext,
        authorize_dispatch_in, create_budget, get_budget, read_project_budgets,
    },
    cost_provider_calls::release_attempt_grant_in,
    work_item_funding::{
        AttemptIdentity, CallStatus, FundingError, end_attempts_in, hold_dead_lease_tickets,
        mark_unknown_in, release_ended_attempts, reserve_next_call_in,
        reserve_retry_in, settle_call_in, set_work_item_limit,
    },
};
use sqlx::{
    PgPool,
    types::chrono::{DateTime, Utc},
};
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
    sqlx::raw_sql("CREATE TABLE factory_board_items (org_id text, factory_project_id text, work_item_id text, metadata jsonb, id uuid DEFAULT gen_random_uuid())")
        .execute(pool).await?;
    sqlx::raw_sql(
        "CREATE TABLE projects (\
         id uuid PRIMARY KEY, org_id text NOT NULL, created_by text NOT NULL, \
         name text NOT NULL, created_at timestamptz NOT NULL, updated_at timestamptz NOT NULL)",
    )
    .execute(pool)
    .await?;
    sqlx::raw_sql(include_str!("../../../../../migrations/0451-cost-controls.sql"))
        .execute(pool)
        .await?;
    sqlx::raw_sql(include_str!("../../../../../migrations/0560-budget-revisions.sql"))
        .execute(pool)
        .await?;
    sqlx::raw_sql(include_str!("../../../../../migrations/0462-cost-dispatch-approval.sql"))
        .execute(pool)
        .await?;
    sqlx::raw_sql(include_str!("../../../../../migrations/0620-budget-nodes.sql")).execute(pool).await?;
    sqlx::raw_sql(include_str!("../../../../../migrations/0555-goal-budget-states.sql").replace("public.", "").as_str())
        .execute(pool).await?;
    sqlx::raw_sql(include_str!("../../../../../migrations/0556-work-plan-admission.sql").replace("public.", "").as_str())
        .execute(pool).await?;
    sqlx::raw_sql(include_str!("../../../../../migrations/0567-planning-deferrals.sql"))
        .execute(pool).await?;
    sqlx::raw_sql(include_str!("../../../../../migrations/0569-goal-budget-agent-approvals.sql"))
        .execute(pool).await?;
    Ok(())
}

async fn seed_project(pool: &PgPool, n: u64) -> TestResult {
    sqlx::query(
        "INSERT INTO projects (id,org_id,created_by,name,created_at,updated_at) \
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
    create_test_budget_unit(pool, n, project, "microUsd", "mid", limit).await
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
async fn a_duplicate_settlement_is_idempotent_and_never_charges_twice() -> TestResult {
    factory_schema::with_factory_pool("costduplicatesettle", |pool, _| async move {
        schema(&pool).await?;
        let project = id(1);
        seed_project(&pool, 1).await?;
        let budget = create_test_budget(&pool, 2, project, 200).await?;
        let identity = start(&pool, 10, project, "duplicate-settlement", 500).await?;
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
        let first = {
            let mut tx = pool.begin().await?;
            let settlement = settle_call_in(&mut tx, &ticket.ticket_id, 30).await?;
            tx.commit().await?;
            settlement
        };
        assert_eq!(first.actual_microusd, 30);
        assert_eq!(first.refunded_microusd, 20);
        let replay = {
            let mut tx = pool.begin().await?;
            let settlement = settle_call_in(&mut tx, &ticket.ticket_id, 30).await?;
            tx.commit().await?;
            settlement
        };
        assert_eq!(replay.actual_microusd, 30);
        assert_eq!(replay.refunded_microusd, 20);
        let conflicts = {
            let mut tx = pool.begin().await?;
            let conflict = settle_call_in(&mut tx, &ticket.ticket_id, 40).await;
            tx.rollback().await?;
            conflict
        };
        assert!(matches!(conflicts, Err(FundingError::SettlementConflict)));
        let ticket_row: (String, i64, i64) = sqlx::query_as(
            "SELECT status,actual_microusd,reserved_microusd \
             FROM factory_work_item_funding_tickets WHERE ticket_id=$1::uuid",
        )
        .bind(&ticket.ticket_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(ticket_row, ("settled".into(), 30, 50));
        let settled_rows: i64 = sqlx::query_scalar(
            "SELECT count(*)::bigint FROM factory_work_item_funding_tickets \
             WHERE pending_start_id=$1::uuid AND status='settled'",
        )
        .bind(&identity.pending_start_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(settled_rows, 1);
        let cost_call: (String, i64) = sqlx::query_as(
            "SELECT state,actual FROM factory_cost_calls WHERE external_reference=$1",
        )
        .bind(&ticket.ticket_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(cost_call, ("settled".into(), 30));
        let snapshot = budget_snapshot(&pool, project, budget.id).await?;
        assert_eq!(snapshot.spent, Some(30));
        assert_eq!(snapshot.reserved, 50);
        end_start(&pool, &identity, "succeeded").await?;
        let released = budget_snapshot(&pool, project, budget.id).await?;
        assert_eq!(released.spent, Some(30));
        assert_eq!(released.reserved, 0);
        assert_eq!(released.remaining, Some(170));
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


#[tokio::test]
#[ignore = "requires a disposable local PostgreSQL database"]
async fn a_new_period_grant_still_checks_the_budget_wide_limit() -> TestResult {
    factory_schema::with_factory_pool("costnewperiod", |pool, _| async move {
        schema(&pool).await?;
        let project = id(1);
        seed_project(&pool, 1).await?;
        let budget = create_test_budget(&pool, 2, project, 100).await?;
        let identity = start(&pool, 10, project, "new-period", 500).await?;
        funded(&pool, &identity, project, Uuid::nil()).await?;
        sqlx::query(
            "UPDATE factory_cost_attempt_grants SET period_from=period_from-interval '1 day',\
             period_to=period_to-interval '1 day' WHERE budget_id=$1",
        )
        .bind(budget.id)
        .execute(&pool)
        .await?;
        sqlx::query(
            "INSERT INTO factory_cost_calls \
             (id,budget_id,pending_start_id,work_item_generation,attempt_ordinal,call_number,org_id,project_id,role,tier,requested_at,expires_at,cap,state,actual,actual_at,external_reference,settled_at) \
             VALUES ($1,$2,$3::uuid,$4,$5,1,$6,$7,'worker','mid',now(),now()+interval '7 days',90,'settled',90,now(),'prior-call',now())",
        )
        .bind(Uuid::new_v4())
        .bind(budget.id)
        .bind(&identity.pending_start_id)
        .bind(identity.work_item_generation)
        .bind(identity.attempt_ordinal)
        .bind(work_item_funding::ORG)
        .bind(project)
        .execute(&pool)
        .await?;
        let refused = {
            let mut tx = pool.begin().await?;
            let refused = reserve_next_call_in(
                &mut tx,
                &identity,
                50,
                "provider",
                "model",
                "scope",
            )
            .await;
            tx.rollback().await?;
            refused
        };
        assert!(matches!(
            refused,
            Err(FundingError::CostControl(CostError::LimitExceeded))
        ));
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
async fn schema_with_agent_calls(pool: &PgPool) -> TestResult {
    schema(pool).await?;
    sqlx::raw_sql(
        "CREATE TABLE factory_agent_calls (\
         id uuid PRIMARY KEY, call_id uuid NOT NULL, budget_id uuid REFERENCES factory_cost_budgets(id), \
         org_id text NOT NULL, project_id uuid NOT NULL, agent_id text NOT NULL, run_id text NOT NULL, \
         role text NOT NULL, tier text NOT NULL, provider text NOT NULL, model text NOT NULL, \
         requested_at timestamptz NOT NULL, cap bigint, state text NOT NULL CHECK (state IN ('reserved','settled','expired')), \
         actual bigint, actual_at timestamptz, settled_at timestamptz, \
         CHECK (cap IS NULL OR cap >= 0), \
         CHECK ((state = 'reserved') = (actual IS NULL AND actual_at IS NULL AND settled_at IS NULL)), \
         CHECK (state = 'reserved' OR actual >= 0), \
         CHECK (state = 'reserved' OR actual_at IS NOT NULL), \
         CHECK (state <> 'settled' OR (actual IS NOT NULL AND settled_at IS NOT NULL)))",
    )
    .execute(pool)
    .await?;
    Ok(())
}

async fn create_test_budget_unit(
    pool: &PgPool,
    n: u64,
    project: Uuid,
    unit: &str,
    tier: &str,
    limit: i64,
) -> Result<CostBudget, CostError> {
    let mut tx = pool.begin().await?;
    let budget = create_budget(
        &mut tx,
        work_item_funding::ORG,
        project,
        &BudgetInput {
            id: id(n),
            owner_id: OWNER.into(),
            goal_id: None,
            tier: tier.into(),
            unit: unit.into(),
            period: "daily".into(),
            limit_amount: limit,
        },
        Timestamp::now(),
    )
    .await?;
    tx.commit().await?;
    Ok(budget)
}

fn now_dt() -> DateTime<Utc> {
    Utc::now()
}

async fn insert_agent_call(
    pool: &PgPool,
    budget: Uuid,
    n: u64,
    tier: &str,
    state: &str,
    cap: i64,
    actual: Option<i64>,
    requested_at: DateTime<Utc>,
) -> TestResult {
    let (actual_at, settled_at) = match state {
        "settled" => (Some(now_dt()), Some(now_dt())),
        "expired" => (Some(now_dt()), None),
        _ => (None, None),
    };
    sqlx::query(
        "INSERT INTO factory_agent_calls \
         (id,call_id,budget_id,org_id,project_id,agent_id,run_id,role,tier,provider,model,requested_at,cap,state,actual,actual_at,settled_at) \
         VALUES ($1,$2,$3,$4,$5,'agent-1','run-1','agent',$6,'test-provider','test-model',$7,$8,$9,$10,$11,$12)",
    )
    .bind(id(n))
    .bind(id(n + 10000))
    .bind(budget)
    .bind(work_item_funding::ORG)
    .bind(id(1))
    .bind(tier)
    .bind(requested_at)
    .bind(cap)
    .bind(state)
    .bind(actual)
    .bind(actual_at)
    .bind(settled_at)
    .execute(pool)
    .await?;
    Ok(())
}

async fn insert_provider_call(
    pool: &PgPool,
    budget: Uuid,
    identity: &AttemptIdentity,
    cap: i64,
    actual: i64,
    reference: &str,
) -> TestResult {
    sqlx::query(
        "INSERT INTO factory_cost_calls \
         (id,budget_id,pending_start_id,work_item_generation,attempt_ordinal,call_number,org_id,project_id,role,tier,requested_at,expires_at,cap,state,actual,actual_at,external_reference,settled_at) \
         VALUES ($1,$2,$3::uuid,$4,$5,1,$6,$7,'worker','mid',now(),now()+interval '7 days',$8,'settled',$9,now(),$10,now())",
    )
    .bind(Uuid::new_v4())
    .bind(budget)
    .bind(&identity.pending_start_id)
    .bind(identity.work_item_generation)
    .bind(identity.attempt_ordinal)
    .bind(work_item_funding::ORG)
    .bind(id(1))
    .bind(cap)
    .bind(actual)
    .bind(reference)
    .execute(pool)
    .await?;
    Ok(())
}

async fn project_budget_snapshots(pool: &PgPool, project: Uuid) -> Result<Vec<BudgetSnapshot>, CostError> {
    let mut tx = pool.begin().await?;
    let snapshots = read_project_budgets(&mut tx, work_item_funding::ORG, project, Timestamp::now()).await?;
    tx.rollback().await?;
    Ok(snapshots)
}

#[tokio::test]
#[ignore = "requires a disposable local PostgreSQL database"]
async fn agent_calls_add_to_cost_call_usage_by_budget_window() -> TestResult {
    factory_schema::with_factory_pool("costagentusage", |pool, _| async move {
        schema_with_agent_calls(&pool).await?;
        let project = id(1);
        seed_project(&pool, 1).await?;
        let budget = create_test_budget_unit(&pool, 2, project, "microUsd", "mid", 1000).await?;
        let identity = start(&pool, 10, project, "agent-usage", 500).await?;
        insert_provider_call(&pool, budget.id, &identity, 10, 10, "provider-call").await?;
        insert_agent_call(&pool, budget.id, 20, "mid", "settled", 40, Some(40), now_dt()).await?;
        insert_agent_call(&pool, budget.id, 21, "mid", "reserved", 30, None, now_dt()).await?;
        insert_agent_call(&pool, budget.id, 22, "mid", "settled", 5, Some(5), now_dt()).await?;
        let snapshot = budget_snapshot(&pool, project, budget.id).await?;
        assert_eq!(snapshot.spent, Some(55));
        assert_eq!(snapshot.reserved, 30);
        assert_eq!(snapshot.remaining, Some(915));
        assert_eq!(snapshot.state, "ok");
        insert_agent_call(&pool, budget.id, 23, "mid", "expired", 20, None, now_dt()).await?;
        let expired = budget_snapshot(&pool, project, budget.id).await?;
        assert_eq!(expired.spent, None);
        assert_eq!(expired.reserved, 50);
        assert_eq!(expired.remaining, None);
        assert_eq!(expired.state, "unknown");
        let snapshots = project_budget_snapshots(&pool, project).await?;
        assert_eq!(snapshots.len(), 1);
        assert_eq!(snapshots[0].unknown_calls, 1);
        assert_eq!(snapshots[0].spent, None);
        assert_eq!(snapshots[0].reserved, 50);
        Ok(())
    })
    .await
}

#[tokio::test]
#[ignore = "requires a disposable local PostgreSQL database"]
async fn agent_calls_count_once_per_call_in_calls_budgets() -> TestResult {
    factory_schema::with_factory_pool("costagentcalls", |pool, _| async move {
        schema_with_agent_calls(&pool).await?;
        let project = id(1);
        seed_project(&pool, 1).await?;
        let budget = create_test_budget_unit(&pool, 2, project, "calls", "mid", 10).await?;
        let other = create_test_budget_unit(&pool, 3, project, "calls", "cheap", 10).await?;
        insert_agent_call(&pool, budget.id, 20, "mid", "settled", 1, Some(1), now_dt()).await?;
        insert_agent_call(&pool, budget.id, 21, "mid", "settled", 1, Some(1), now_dt()).await?;
        insert_agent_call(&pool, budget.id, 22, "mid", "reserved", 1, None, now_dt()).await?;
        insert_agent_call(&pool, budget.id, 23, "mid", "settled", 1, Some(1), Utc::now() - Duration::days(1)).await?;
        insert_agent_call(&pool, other.id, 30, "cheap", "settled", 1, Some(1), now_dt()).await?;
        let snapshot = budget_snapshot(&pool, project, budget.id).await?;
        assert_eq!(snapshot.spent, Some(2));
        assert_eq!(snapshot.reserved, 1);
        assert_eq!(snapshot.remaining, Some(7));
        assert_eq!(snapshot.state, "ok");
        insert_agent_call(&pool, budget.id, 24, "mid", "expired", 1, None, now_dt()).await?;
        insert_agent_call(&pool, other.id, 31, "cheap", "expired", 1, None, now_dt()).await?;
        let expired = budget_snapshot(&pool, project, budget.id).await?;
        assert_eq!(expired.spent, None);
        assert_eq!(expired.reserved, 2);
        assert_eq!(expired.remaining, None);
        assert_eq!(expired.state, "unknown");
        let snapshots = project_budget_snapshots(&pool, project).await?;
        assert_eq!(snapshots.len(), 2);
        let first = snapshots.iter().find(|snapshot| snapshot.tier == "mid").expect("mid budget snapshot");
        assert_eq!(first.unknown_calls, 1);
        assert_eq!(first.spent, None);
        assert_eq!(first.reserved, 2);
        let second = snapshots.iter().find(|snapshot| snapshot.tier == "cheap").expect("cheap budget snapshot");
        assert_eq!(second.unknown_calls, 1);
        assert_eq!(second.spent, None);
        assert_eq!(second.reserved, 1);
        Ok(())
    })
    .await
}

#[tokio::test]
#[ignore = "requires a disposable local PostgreSQL database"]
async fn budget_reads_work_before_the_agent_call_ledger_exists() -> TestResult {
    factory_schema::with_factory_pool("costagentmissing", |pool, _| async move {
        schema(&pool).await?;
        let project = id(1);
        seed_project(&pool, 1).await?;
        let budget = create_test_budget(&pool, 2, project, 100).await?;
        let snapshot = budget_snapshot(&pool, project, budget.id).await?;
        assert_eq!(snapshot.spent, Some(0));
        assert_eq!(snapshot.reserved, 0);
        assert_eq!(snapshot.remaining, Some(100));
        assert_eq!(snapshot.state, "ok");
        let snapshots = project_budget_snapshots(&pool, project).await?;
        assert_eq!(snapshots.len(), 1);
        assert_eq!(snapshots[0].unknown_calls, 0);
        Ok(())
    })
    .await
}
