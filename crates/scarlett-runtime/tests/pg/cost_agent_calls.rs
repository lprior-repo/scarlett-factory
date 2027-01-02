use std::{error::Error, sync::Arc};

use jiff::Timestamp;
use scarlett_runtime::pg::cost_agent_calls::{
    AgentCallAuthorization, AgentCallCostContext, CallCost, actual_cost, begin_agent_call,
    reservation_cost, settle_agent_call,
};
use scarlett_runtime::pg::cost_control::{BudgetInput, CostError, create_budget};
use scarlett_runtime::pg::work_item_funding::FundingError;
use scarlett_runtime::providers::BillableTokens;
use sqlx::PgPool;
use tokio::sync::Barrier;
use uuid::Uuid;

use super::{factory_schema, work_item_funding};

#[path = "cost_agent_calls/goal_http.rs"]
mod goal_http;

type TestResult = Result<(), Box<dyn Error>>;

const ORG: &str = "agent-call-org";

fn id(n: u64) -> Uuid {
    Uuid::parse_str(&work_item_funding::uuid(n)).expect("valid fixture uuid")
}

fn at() -> Timestamp {
    Timestamp::now()
}

fn context(project: Uuid) -> AgentCallCostContext<'static> {
    AgentCallCostContext {
        org_id: ORG,
        project_id: project,
        agent_id: "agent-1",
        run_id: "run-1",
        tier: "mid",
        provider: "test-provider",
        model: "test-model",
        at: at(),
    }
}

async fn schema(pool: &PgPool) -> TestResult {
    work_item_funding::schema_setup(pool).await?;
    sqlx::raw_sql("CREATE TABLE factory_board_items (org_id text, factory_project_id text, work_item_id text, metadata jsonb, id uuid DEFAULT gen_random_uuid()); CREATE TABLE factory_open_runs (org_id text, factory_project_id text, work_item_id text, kickoff_id text)")
        .execute(pool).await?;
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
    sqlx::raw_sql(include_str!("../../../../migrations/0463-agent-call-costs.sql"))
        .execute(pool)
        .await?;
    sqlx::raw_sql(include_str!("../../../../migrations/0555-goal-budget-states.sql").replace("public.", "").as_str())
        .execute(pool).await?;
    sqlx::raw_sql(include_str!("../../../../migrations/0569-goal-budget-agent-approvals.sql"))
        .execute(pool).await?;
    sqlx::raw_sql(include_str!("../../../../migrations/0575-agent-call-attempts.sql"))
        .execute(pool).await?;
    for sql in [include_str!("../../../../migrations/0620-budget-nodes.sql"), include_str!("../../../../migrations/0621-call-attribution.sql")] {
        sqlx::raw_sql(sql).execute(pool).await?;
    }
    sqlx::query(
        "INSERT INTO projects (id,org_id,created_by,name,created_at,updated_at) \
         VALUES ($1,$2,'owner','agent call fixture',now(),now())",
    )
    .bind(id(1))
    .bind(ORG)
    .execute(pool)
    .await?;
    Ok(())
}

async fn budget(
    pool: &PgPool,
    n: u64,
    project: Uuid,
    tier: &str,
    unit: &str,
    limit: i64,
) -> Result<uuid::Uuid, CostError> {
    let mut tx = pool.begin().await?;
    let created = create_budget(
        &mut tx,
        ORG,
        project,
        &BudgetInput {
            id: id(n),
            owner_id: "owner".into(),
            goal_id: None,
            tier: tier.into(),
            unit: unit.into(),
            period: "daily".into(),
            limit_amount: limit,
        },
        at(),
    )
    .await?;
    tx.commit().await?;
    Ok(created.id)
}

#[test]
fn pricing_never_fabricates_a_zero_charge() -> TestResult {
    assert_eq!(
        reservation_cost("openai/no-such-model", 1_000, Some(100)),
        CallCost::Unknown
    );
    assert_eq!(
        actual_cost("openai/no-such-model", &BillableTokens::default()),
        None
    );
    assert_eq!(
        actual_cost("openai/gpt-5.4:fast", &BillableTokens::default()),
        None
    );
    let mut priced = false;
    for model in [
        "openai/gpt-5.4:fast",
        "anthropic/claude-haiku-4-5",
        "google/gemini-2.5-flash",
        "claude-sonnet-4-5",
        "deepseek-v4-pro",
    ] {
        if let CallCost::AtMost(worst_case) = reservation_cost(model, 1_000, Some(100)) {
            assert!(worst_case > 0);
            let tokens = BillableTokens {
                uncached_input: Some(1_000_000),
                cached_input_read: Some(0),
                cache_write: Some(0),
                output: Some(1_000_000),
                cached_share_unknown: false,
                inconsistent_total: false,
            };
            assert!(actual_cost(model, &tokens).is_some_and(|charge| charge > 0));
            priced = true;
        }
    }
    assert!(priced, "the builtin catalog must contain a priced model");
    Ok(())
}

#[tokio::test]
#[ignore = "requires a disposable local PostgreSQL database"]
async fn agent_calls_charge_only_the_linked_goal_budget() -> TestResult {
    factory_schema::with_factory_pool("agentgoalbudget", |pool, _| async move {
        schema(&pool).await?;
        let project = id(1);
        sqlx::query("INSERT INTO factory_open_runs VALUES ($1,$2,'item','run-1')")
            .bind(ORG).bind(project.to_string()).execute(&pool).await?;
        sqlx::query("INSERT INTO factory_board_items (org_id,factory_project_id,work_item_id,metadata) VALUES ($1,$2,'item','{\"objectiveId\":\"goal-a\"}')")
            .bind(ORG).bind(project.to_string()).execute(&pool).await?;
        let mut tx = pool.begin().await?;
        for (n, goal, limit) in [(2, "goal-a", 100), (3, "goal-b", 1)] {
            create_budget(&mut tx, ORG, project, &BudgetInput { id: id(n), owner_id: "owner".into(), goal_id: Some(goal.into()), tier: "mid".into(), unit: "microUsd".into(), period: "daily".into(), limit_amount: limit }, at()).await?;
        }
        tx.commit().await?;
        assert!(begin_agent_call(&pool, context(project), CallCost::AtMost(100), None).await.is_ok());
        let refused = begin_agent_call(&pool, context(project), CallCost::AtMost(1), None).await;
        let Err(FundingError::AgentGoalApprovalRequired { call_id, approval_id }) = refused else {
            panic!("expected a goal approval");
        };
        let state: (String, Uuid, String) = sqlx::query_as(
            "SELECT status,approval_id,blocked_work_item_id FROM factory_goal_budget_states WHERE goal_id='goal-a'",
        ).fetch_one(&pool).await?;
        assert_eq!(state, ("needs_owner".into(), approval_id, "item".into()));
        let mut tx = pool.begin().await?;
        let rejected = scarlett_runtime::pg::cost_approvals::approve_approval(
            &mut tx, ORG, project, approval_id, "other", 1, "other", "hash",
        ).await;
        assert!(matches!(rejected, Err(CostError::NotOwner)));
        tx.rollback().await?;
        let mut tx = pool.begin().await?;
        let decision = scarlett_runtime::pg::cost_approvals::approve_approval(
            &mut tx, ORG, project, approval_id, "owner", 1, "owner", "hash",
        ).await?;
        assert_eq!(decision.approval.requested_limit, 101);
        scarlett_runtime::pg::cost_approvals::requeue_approved_start(&mut tx, ORG, project, approval_id).await?;
        tx.commit().await?;
        let retry = || scarlett_runtime::pg::cost_agent_calls::begin_identified_agent_call(
            &pool, context(project), CallCost::AtMost(1), None, call_id,
        );
        let (left, right) = tokio::join!(retry(), retry());
        let (won, lost) = if left.is_ok() { (left, right) } else { (right, left) };
        assert!(matches!(won?, AgentCallAuthorization::Reserved(r) if r.call_id == call_id));
        assert!(matches!(lost, Err(FundingError::CallAlreadyReserved { .. })));
        settle_agent_call(&pool, call_id, Some(1), at()).await?;
        assert!(matches!(retry().await, Err(FundingError::CallAlreadyReserved { .. })));
        let consumed: (i64, bool, String) = sqlx::query_as(
            "SELECT (SELECT count(*) FROM factory_agent_calls WHERE call_id=$1),
                    a.consumed_at IS NOT NULL,g.status FROM factory_cost_approvals a
             JOIN factory_goal_budget_states g ON g.approval_id=a.id WHERE a.id=$2",
        ).bind(call_id).bind(approval_id).fetch_one(&pool).await?;
        assert_eq!(consumed, (1, true, "active".into()));
        Ok(())
    }).await
}

#[tokio::test]
#[ignore = "requires a disposable local PostgreSQL database"]
async fn two_parallel_calls_fit_and_the_next_one_is_refused_before_network() -> TestResult {
    factory_schema::with_factory_pool("agentcallrace", |pool, _| async move {
        schema(&pool).await?;
        let project = id(1);
        budget(&pool, 2, project, "mid", "microUsd", 1_000).await?;
        let barrier = Arc::new(Barrier::new(3));
        let mut tasks = Vec::new();
        for _ in 0..2 {
            let pool = pool.clone();
            let barrier = barrier.clone();
            tasks.push(tokio::spawn(async move {
                barrier.wait().await;
                begin_agent_call(&pool, context(project), CallCost::AtMost(400), None).await
            }));
        }
        barrier.wait().await;
        let results = [tasks.remove(0).await?, tasks.remove(0).await?];
        assert!(results.iter().all(|result| result.is_ok()), "{results:?}");
        let third = begin_agent_call(&pool, context(project), CallCost::AtMost(400), None).await;
        assert!(matches!(
            third,
            Err(FundingError::CostControl(CostError::LimitExceeded))
        ));
        let rows: i64 = sqlx::query_scalar("SELECT count(*)::bigint FROM factory_agent_calls")
            .fetch_one(&pool)
            .await?;
        assert_eq!(rows, 2);
        let reserved: i64 = sqlx::query_scalar(
            "SELECT COALESCE(sum(cap),0)::bigint FROM factory_agent_calls WHERE state='reserved'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(reserved, 800);
        let extra = begin_agent_call(&pool, context(project), CallCost::AtMost(100), None).await;
        assert!(extra.is_ok());
        Ok(())
    })
    .await
}

#[tokio::test]
#[ignore = "requires a disposable local PostgreSQL database"]
async fn provider_calls_and_settled_agent_calls_share_the_budget() -> TestResult {
    factory_schema::with_factory_pool("agentcallusage", |pool, _| async move {
        schema(&pool).await?;
        let project = id(1);
        budget(&pool, 2, project, "mid", "microUsd", 1_000).await?;
        sqlx::query(
            "INSERT INTO factory_cost_calls \
             (id,budget_id,pending_start_id,work_item_generation,attempt_ordinal,call_number,org_id,project_id,role,tier,requested_at,expires_at,cap,state,actual,actual_at,external_reference,settled_at) \
             VALUES ($1,$2,$3::uuid,1,1,1,$4,$5,'worker','mid',now(),now()+interval '7 days',700,'settled',700,now(),'provider-ticket',now())",
        )
        .bind(id(3))
        .bind(id(2))
        .bind(Uuid::new_v4())
        .bind(ORG)
        .bind(project)
        .execute(&pool)
        .await?;
        let refused = begin_agent_call(&pool, context(project), CallCost::AtMost(400), None).await;
        assert!(matches!(
            refused,
            Err(FundingError::CostControl(CostError::LimitExceeded))
        ));
        let admitted = begin_agent_call(&pool, context(project), CallCost::AtMost(300), None).await;
        assert!(admitted.is_ok());
        let reservation = match admitted {
            Ok(AgentCallAuthorization::Reserved(reservation)) => reservation,
            other => panic!("expected reserved: {other:?}"),
        };
        settle_agent_call(&pool, reservation.call_id, Some(100), at()).await?;
        settle_agent_call(&pool, reservation.call_id, Some(100), at()).await?;
        assert!(matches!(
            settle_agent_call(&pool, reservation.call_id, Some(101), at()).await,
            Err(FundingError::SettlementConflict)
        ));
        assert!(matches!(
            settle_agent_call(&pool, Uuid::new_v4(), Some(1), at()).await,
            Err(FundingError::MissingTicket)
        ));
        let actual: Option<i64> = sqlx::query_scalar(
            "SELECT actual FROM factory_agent_calls WHERE call_id=$1",
        )
        .bind(reservation.call_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(actual, Some(100));
        let after_settle = begin_agent_call(&pool, context(project), CallCost::AtMost(200), None).await;
        assert!(after_settle.is_ok());
        Ok(())
    })
    .await
}

#[tokio::test]
#[ignore = "requires a disposable local PostgreSQL database"]
async fn pass_through_is_recorded_and_settled() -> TestResult {
    factory_schema::with_factory_pool("agentcallpass", |pool, _| async move {
        schema(&pool).await?;
        let project = id(1);
        budget(&pool, 2, project, "mid", "microUsd", 1_000).await?;
        let mut ctx = context(project);
        ctx.tier = "smart";
        let authorized = begin_agent_call(&pool, ctx, CallCost::AtMost(100), None).await?;
        let reservation = match authorized {
            AgentCallAuthorization::PassThrough(reservation) => reservation,
            other => panic!("expected pass-through: {other:?}"),
        };
        let recorded: (Option<Uuid>, Option<i64>, String) = sqlx::query_as(
            "SELECT budget_id,cap,state FROM factory_agent_calls WHERE call_id=$1",
        )
        .bind(reservation.call_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(recorded.0, None);
        assert_eq!(recorded.1, None);
        assert_eq!(recorded.2, "reserved");
        settle_agent_call(&pool, reservation.call_id, None, at()).await?;
        let state: String = sqlx::query_scalar(
            "SELECT state FROM factory_agent_calls WHERE call_id=$1",
        )
        .bind(reservation.call_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(state, "expired");
        Ok(())
    })
    .await
}

#[tokio::test]
#[ignore = "requires a disposable local PostgreSQL database"]
async fn unknown_price_is_refused_without_writing_a_zero_reservation() -> TestResult {
    factory_schema::with_factory_pool("agentcallunknown", |pool, _| async move {
        schema(&pool).await?;
        let project = id(1);
        budget(&pool, 2, project, "mid", "microUsd", 1_000).await?;
        let refused = begin_agent_call(&pool, context(project), CallCost::Unknown, None).await;
        assert!(matches!(
            refused,
            Err(FundingError::CostEnforcementUnavailable)
        ));
        let rows: i64 = sqlx::query_scalar("SELECT count(*)::bigint FROM factory_agent_calls")
            .fetch_one(&pool)
            .await?;
        assert_eq!(rows, 0);
        Ok(())
    })
    .await
}

#[path = "cost_agent_calls/daily_limits.rs"]
mod daily_limits;
