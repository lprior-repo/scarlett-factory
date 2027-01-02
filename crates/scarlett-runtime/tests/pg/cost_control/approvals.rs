use std::sync::Arc;

use jiff::Timestamp;
use scarlett_runtime::pg::{
    cost_approvals::{
        DispatchAuthorization, approve_approval, dismiss_approval,
        authorize_or_request_dispatch_in, request_increase, requeue_approved_start,
    },
    cost_control::{BudgetInput, CostError, authorize_dispatch_in, create_budget, get_budget},
    work_item_funding::{
        AttemptIdentity, FundingError, fund_attempt_with_cost_in, reserve_next_call_in,
        reserve_retry_in,
    },
};
use sqlx::PgPool;
use tokio::sync::Barrier;
use uuid::Uuid;

use super::super::{factory_schema, work_item_funding};
use super::{
    GRANT, OWNER, TestResult, approval, approve, approved_start, authorize, budget_snapshot,
    context, create_test_budget, create_test_budget_unit, fail_for_approval, funded, id,
    insert_agent_call, lease_again, now_dt, schema, schema_with_agent_calls, seed_project, start,
};

#[path = "approvals/owner.rs"]
mod owner;

async fn consume_once(
    pool: &PgPool,
    identity: &AttemptIdentity,
    project: Uuid,
    approval_id: Uuid,
) -> Result<(), FundingError> {
    let mut tx = pool.begin().await?;
    let result = authorize_dispatch_in(
        &mut tx,
        identity,
        context(project, approval_id, Timestamp::now()),
    )
    .await;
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

#[tokio::test]
#[ignore = "requires a disposable local PostgreSQL database"]
async fn exhausted_goal_budget_requests_owner_and_blocks_linked_work() -> TestResult {
    factory_schema::with_factory_pool("goalbudgetapproval", |pool, _| async move {
        schema(&pool).await?;
        let project = id(1);
        seed_project(&pool, 1).await?;
        sqlx::query("INSERT INTO factory_board_items (org_id,factory_project_id,work_item_id,metadata)
                     SELECT $1,$2,item,jsonb_build_object('objectiveId','goal-a','flowItem','feature','planType','planned')
                     FROM unnest(ARRAY['item','peer','scheduled','automatic']) AS items(item)")
            .bind(work_item_funding::ORG).bind(project.to_string()).execute(&pool).await?;
        let mut tx = pool.begin().await?;
        create_budget(&mut tx, work_item_funding::ORG, project, &BudgetInput { id: id(2), owner_id: OWNER.into(), goal_id: Some("goal-a".into()), tier: "mid".into(), unit: "microUsd".into(), period: "daily".into(), limit_amount: GRANT / 2 }, Timestamp::now()).await?;
        tx.commit().await?;
        let mut tx = pool.begin().await?;
        let org = work_item_funding::ORG;
        let key = project.to_string();
        let revision = scarlett_runtime::adapters::work_plan_admission::admit(&mut tx, org, &key, "item").await?;
        assert!(revision.is_some());
        tx.commit().await?;
        let identity = start(&pool, 10, project, "item", 500).await?;
        let mut tx = pool.begin().await?;
        let result = authorize_or_request_dispatch_in(&mut tx, &identity, context(project, Uuid::nil(), Timestamp::now())).await?;
        tx.commit().await?;
        let DispatchAuthorization::ApprovalRequired(approval) = result else { panic!("expected approval") };
        let state: (String, Uuid, String) = sqlx::query_as("SELECT status,approval_id,blocked_work_item_id FROM factory_goal_budget_states WHERE org_id=$1 AND project_id=$2 AND goal_id='goal-a'")
            .bind(work_item_funding::ORG).bind(project).fetch_one(&pool).await?;
        assert_eq!(state, ("needs_owner".into(), approval.approval_id, "item".into()));
        assert_eq!(approval.spent, Some(0));
        let mut tx = pool.begin().await?;
        let admitted = scarlett_runtime::adapters::work_plan_admission::admit(&mut tx, org, &key, "item").await?;
        assert_eq!(admitted, revision);
        assert!(scarlett_runtime::adapters::work_plan_admission::admit(&mut tx, org, &key, "peer").await?.is_none());
        tx.commit().await?;
        for origin in ["scheduled", "automatic"] {
            blocked_decision(&pool, org, &key, origin).await?;
        }
        fail_for_approval(&pool, &identity).await?;
        approve(&pool, project, &approval, "goal-owner").await?;
        lease_again(&pool, &identity).await?;
        let mut retry = identity;
        retry.claim_generation += 1;
        let mut tx = pool.begin().await?;
        let outcome = authorize_or_request_dispatch_in(&mut tx, &retry, context(project, Uuid::nil(), Timestamp::now())).await?;
        assert!(matches!(outcome, DispatchAuthorization::Authorized));
        tx.commit().await?;
        let resumed: (String, bool, i64) = sqlx::query_as(
            "SELECT s.status,a.consumed_at IS NOT NULL,g.remaining FROM factory_goal_budget_states s
             JOIN factory_cost_approvals a ON a.id=s.approval_id
             JOIN factory_cost_attempt_grants g ON g.pending_start_id=a.pending_start_id AND g.budget_id=a.budget_id
             WHERE s.approval_id=$1",
        ).bind(approval.approval_id).fetch_one(&pool).await?;
        assert_eq!(resumed, ("active".into(), true, GRANT));
        Ok(())
    }).await
}

async fn blocked_decision(pool: &PgPool, org: &str, project: &str, item: &str) -> TestResult {
    use scarlett_runtime::adapters::work_plan_admission::{Decision, insert};
    let mut tx = pool.begin().await?;
    let id = insert(&mut tx, Decision {
        org, project, evaluation: "evaluation", work_item: Some(item), identity: item,
        source: Some(item), chain: &serde_json::json!([]), actor: None,
        decision: &serde_json::json!({"type":"invokeSkill","role":"work","skillName":"factory-build"}),
        status: "pending", now: now_dt(), completed: false,
    }).await?;
    tx.commit().await?;
    let stored: (String, Option<String>) = sqlx::query_as(
        "SELECT status,plan_revision FROM factory_deferred_decisions WHERE id=$1::uuid",
    ).bind(id).fetch_one(pool).await?;
    assert_eq!(stored, ("failed".into(), None));
    Ok(())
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
async fn a_duplicate_approve_replays_the_original_decision_without_applying_twice() -> TestResult {
    factory_schema::with_factory_pool("costduplicateapprove", |pool, _| async move {
        schema(&pool).await?;
        let project = id(1);
        seed_project(&pool, 1).await?;
        let budget = create_test_budget(&pool, 2, project, GRANT).await?;
        let identity = start(&pool, 10, project, "duplicate-approve", 500).await?;
        funded(&pool, &identity, project, Uuid::nil()).await?;
        let pending = approval(&pool, &identity, project, 200, Timestamp::now()).await?;
        assert_eq!(pending.budget_id, budget.id);
        let key = "duplicate-approve-key";
        let first = {
            let mut tx = pool.begin().await?;
            let decision = approve_approval(
                &mut tx,
                work_item_funding::ORG,
                project,
                pending.approval_id,
                OWNER,
                pending.revision,
                key,
                "request-hash",
            )
            .await?;
            tx.commit().await?;
            decision
        };
        assert_eq!(first.approval.status, "approved");
        assert_eq!(first.approval.revision, pending.revision + 1);
        assert_eq!(first.budget.as_ref().expect("budget").limit_amount, GRANT);
        let replay = {
            let mut tx = pool.begin().await?;
            let decision = approve_approval(
                &mut tx,
                work_item_funding::ORG,
                project,
                pending.approval_id,
                OWNER,
                pending.revision,
                key,
                "request-hash",
            )
            .await?;
            tx.commit().await?;
            decision
        };
        assert_eq!(replay.approval.approval_id, first.approval.approval_id);
        assert_eq!(replay.approval.revision, first.approval.revision);
        assert_eq!(replay.approval.decided_at, first.approval.decided_at);
        assert_eq!(replay.budget.as_ref().expect("budget").limit_amount, GRANT);
        let stored: (String, i64) = sqlx::query_as(
            "SELECT status,revision::bigint FROM factory_cost_approvals WHERE id=$1",
        )
        .bind(pending.approval_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(stored, ("approved".into(), pending.revision + 1));
        let snapshot = budget_snapshot(&pool, project, budget.id).await?;
        assert_eq!(snapshot.limit_amount, GRANT);
        assert_eq!(snapshot.revision, 1);
        let project_revision: i64 = sqlx::query_scalar(
            "SELECT revision::bigint FROM factory_cost_project_state \
             WHERE org_id=$1 AND project_id=$2",
        )
        .bind(work_item_funding::ORG)
        .bind(project)
        .fetch_one(&pool)
        .await?;
        let idempotency_rows: i64 = sqlx::query_scalar(
            "SELECT count(*)::bigint FROM factory_cost_idempotency \
             WHERE org_id=$1 AND project_id=$2 AND operation='cost_approval.approve' \
               AND idempotency_key=$3",
        )
        .bind(work_item_funding::ORG)
        .bind(project)
        .bind(key)
        .fetch_one(&pool)
        .await?;
        assert_eq!(idempotency_rows, 1);
        let mut tx = pool.begin().await?;
        let conflict = approve_approval(
            &mut tx,
            work_item_funding::ORG,
            project,
            pending.approval_id,
            OWNER,
            pending.revision,
            "duplicate-approve-other-key",
            "request-hash",
        )
        .await;
        assert!(matches!(conflict, Err(CostError::AlreadyDecided)));
        tx.rollback().await?;
        let mut tx = pool.begin().await?;
        let mismatched = approve_approval(
            &mut tx,
            work_item_funding::ORG,
            project,
            pending.approval_id,
            OWNER,
            pending.revision,
            key,
            "different-request-hash",
        )
        .await;
        assert!(matches!(mismatched, Err(CostError::IdempotencyConflict)));
        tx.rollback().await?;
        let after: (i64, i64) = sqlx::query_as(
            "SELECT revision::bigint,(SELECT revision::bigint FROM factory_cost_project_state \
             WHERE org_id=$1 AND project_id=$2) FROM factory_cost_approvals WHERE id=$3",
        )
        .bind(work_item_funding::ORG)
        .bind(project)
        .bind(pending.approval_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(after, (pending.revision + 1, project_revision));
        assert_eq!(budget_snapshot(&pool, project, budget.id).await?.limit_amount, GRANT);
        Ok(())
    })
    .await
}

#[tokio::test]
#[ignore = "requires a disposable local PostgreSQL database"]
async fn a_stale_revision_cannot_approve_an_approval() -> TestResult {
    factory_schema::with_factory_pool("coststaleapprove", |pool, _| async move {
        schema(&pool).await?;
        let project = id(1);
        seed_project(&pool, 1).await?;
        let budget = create_test_budget(&pool, 2, project, GRANT).await?;
        let identity = start(&pool, 10, project, "stale-approve", 500).await?;
        funded(&pool, &identity, project, Uuid::nil()).await?;
        let pending = approval(&pool, &identity, project, 200, Timestamp::now()).await?;
        assert_eq!(pending.budget_id, budget.id);
        sqlx::query(
            "UPDATE factory_cost_approvals SET revision=revision+1 WHERE id=$1",
        )
        .bind(pending.approval_id)
        .execute(&pool)
        .await?;
        let current_revision = pending.revision + 1;
        let stale = {
            let mut tx = pool.begin().await?;
            let stale = approve_approval(
                &mut tx,
                work_item_funding::ORG,
                project,
                pending.approval_id,
                OWNER,
                current_revision - 1,
                "stale-approve-key",
                "request-hash",
            )
            .await;
            tx.rollback().await?;
            stale
        };
        assert!(matches!(stale, Err(CostError::RevisionConflict)));
        let stored: (String, i64) = sqlx::query_as(
            "SELECT status,revision::bigint FROM factory_cost_approvals WHERE id=$1",
        )
        .bind(pending.approval_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(stored, ("pending".into(), current_revision));
        assert_eq!(budget_snapshot(&pool, project, budget.id).await?.limit_amount, GRANT);
        Ok(())
    })
    .await
}

#[tokio::test]
#[ignore = "requires a disposable local PostgreSQL database"]
async fn dismissal_keeps_the_work_blocked_and_the_budget_unchanged() -> TestResult {
    factory_schema::with_factory_pool("costdismiss", |pool, _| async move {
        schema(&pool).await?;
        let project = id(1);
        seed_project(&pool, 1).await?;
        let budget = create_test_budget(&pool, 2, project, GRANT).await?;
        let identity = start(&pool, 10, project, "dismiss", 500).await?;
        funded(&pool, &identity, project, Uuid::nil()).await?;
        let pending = approval(&pool, &identity, project, 200, Timestamp::now()).await?;
        assert_eq!(pending.budget_id, budget.id);
        fail_for_approval(&pool, &identity).await?;
        let dismissed = {
            let mut tx = pool.begin().await?;
            let dismissed = dismiss_approval(
                &mut tx,
                work_item_funding::ORG,
                project,
                pending.approval_id,
                OWNER,
                pending.revision,
                "owner rejected the increase",
                "dismiss-key",
                "request-hash",
            )
            .await?;
            tx.commit().await?;
            dismissed
        };
        assert_eq!(dismissed.status, "dismissed");
        assert_eq!(dismissed.revision, pending.revision + 1);
        let stored: (String, String) = sqlx::query_as(
            "SELECT status,failure_code FROM factory_pending_starts WHERE id=$1::uuid",
        )
        .bind(&identity.pending_start_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(stored, ("failed".into(), "cost_approval_required".into()));
        let snapshot = budget_snapshot(&pool, project, budget.id).await?;
        assert_eq!(snapshot.limit_amount, GRANT);
        assert_eq!(snapshot.reserved, GRANT);
        let blocked = start(&pool, 20, project, "dismiss-retry", 500).await?;
        let mut tx = pool.begin().await?;
        let requested = authorize_or_request_dispatch_in(
            &mut tx,
            &blocked,
            context(project, pending.approval_id, Timestamp::now()),
        )
        .await?;
        tx.commit().await?;
        let DispatchAuthorization::ApprovalRequired(requested) = requested else {
            panic!("a dismissed approval must not authorize a dispatch");
        };
        assert_ne!(requested.approval_id, pending.approval_id);
        assert_eq!(requested.status, "pending");
        assert_eq!(requested.current_limit, GRANT);
        let consumptions: i64 = sqlx::query_scalar(
            "SELECT count(*)::bigint FROM factory_cost_approval_consumptions WHERE approval_id=$1",
        )
        .bind(pending.approval_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(consumptions, 0);
        let approvals: i64 = sqlx::query_scalar(
            "SELECT count(*)::bigint FROM factory_cost_approvals \
             WHERE pending_start_id=$1::uuid AND status='pending'",
        )
        .bind(&blocked.pending_start_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(approvals, 1);
        let dismissed_state: (String, i64) = sqlx::query_as(
            "SELECT status,revision::bigint FROM factory_cost_approvals WHERE id=$1",
        )
        .bind(pending.approval_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(dismissed_state, ("dismissed".into(), pending.revision + 1));
        assert_eq!(budget_snapshot(&pool, project, budget.id).await?.limit_amount, GRANT);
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
        let expires_at: sqlx::types::chrono::DateTime<sqlx::types::chrono::Utc> =
            sqlx::query_scalar("SELECT expires_at FROM factory_cost_approvals WHERE id=$1")
                .bind(pending.approval_id)
                .fetch_one(&pool)
                .await?;
        let expired_nanos = i32::try_from(expires_at.timestamp_subsec_nanos())?;
        let expired = Timestamp::new(expires_at.timestamp(), expired_nanos)?;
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

#[tokio::test]
#[ignore = "requires a disposable local PostgreSQL database"]
async fn concurrent_dispatches_consume_one_approval_exactly_once() -> TestResult {
    factory_schema::with_factory_pool("costconsumerace", |pool, _| async move {
        schema(&pool).await?;
        let project = id(1);
        seed_project(&pool, 1).await?;
        let budget = create_test_budget(&pool, 2, project, GRANT).await?;
        let (identity, pending) = approved_start(&pool, 10, project, budget.id).await?;
        let mut tx = pool.begin().await?;
        let identity =
            fund_attempt_with_cost_in(&mut tx, &identity, 2, 3, GRANT, None, None).await?;
        tx.commit().await?;
        let staged: i64 = sqlx::query_scalar(
            "SELECT count(*)::bigint FROM factory_cost_dispatch_context \
             WHERE pending_start_id=$1::uuid AND work_item_generation=$2 AND attempt_ordinal=$3",
        )
        .bind(&identity.pending_start_id)
        .bind(identity.work_item_generation)
        .bind(identity.attempt_ordinal)
        .fetch_one(&pool)
        .await?;
        assert_eq!(staged, 0);
        let barrier = Arc::new(Barrier::new(3));
        let mut tasks = Vec::new();
        for _ in 0..2 {
            let pool = pool.clone();
            let identity = identity.clone();
            let approval_id = pending.approval_id;
            let barrier = barrier.clone();
            tasks.push(tokio::spawn(async move {
                barrier.wait().await;
                consume_once(&pool, &identity, project, approval_id).await
            }));
        }
        barrier.wait().await;
        let results = [tasks.remove(0).await?, tasks.remove(0).await?];
        assert_eq!(results.iter().filter(|result| result.is_ok()).count(), 1);
        assert!(results.iter().any(|result| matches!(
            result,
            Err(FundingError::CostControl(CostError::AlreadyDecided))
        )));
        let consumptions: i64 = sqlx::query_scalar(
            "SELECT count(*)::bigint FROM factory_cost_approval_consumptions \
             WHERE approval_id=$1 AND attempt_ordinal=$2",
        )
        .bind(pending.approval_id)
        .bind(identity.attempt_ordinal)
        .fetch_one(&pool)
        .await?;
        assert_eq!(consumptions, 1);
        let context_rows: i64 = sqlx::query_scalar(
            "SELECT count(*)::bigint FROM factory_cost_dispatch_context \
             WHERE pending_start_id=$1::uuid AND attempt_ordinal=$2",
        )
        .bind(&identity.pending_start_id)
        .bind(identity.attempt_ordinal)
        .fetch_one(&pool)
        .await?;
        assert_eq!(context_rows, 1);
        let approval_state: (Option<String>, i64) = sqlx::query_as(
            "SELECT consumed_at::text,revision::bigint FROM factory_cost_approvals WHERE id=$1",
        )
        .bind(pending.approval_id)
        .fetch_one(&pool)
        .await?;
        assert!(approval_state.0.is_some());
        assert_eq!(approval_state.1, pending.revision + 2);
        let snapshot = budget_snapshot(&pool, project, budget.id).await?;
        assert_eq!(snapshot.limit_amount, GRANT);
        assert_eq!(snapshot.reserved, GRANT);
        assert_eq!(snapshot.spent, Some(0));
        Ok(())
    })
    .await
}

#[tokio::test]
#[ignore = "requires a disposable local PostgreSQL database"]
async fn a_second_provider_call_beyond_the_attempt_grant_is_refused() -> TestResult {
    factory_schema::with_factory_pool("costsecondcall", |pool, _| async move {
        schema(&pool).await?;
        let project = id(1);
        seed_project(&pool, 1).await?;
        let budget = create_test_budget(&pool, 2, project, 200).await?;
        let identity = start(&pool, 10, project, "second-call", 500).await?;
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
        let second = {
            let mut tx = pool.begin().await?;
            let second = reserve_next_call_in(
                &mut tx,
                &identity,
                50,
                "provider",
                "model",
                "scope",
            )
            .await;
            tx.rollback().await?;
            second
        };
        assert!(matches!(second, Err(FundingError::AttemptAllowanceExceeded)));
        let calls: i64 = sqlx::query_scalar(
            "SELECT count(*)::bigint FROM factory_cost_calls WHERE pending_start_id=$1::uuid",
        )
        .bind(&identity.pending_start_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(calls, 1);
        let remaining: i64 = sqlx::query_scalar(
            "SELECT remaining FROM factory_cost_attempt_grants WHERE budget_id=$1",
        )
        .bind(budget.id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(remaining, GRANT - 50);
        assert_eq!(ticket.call_number, 1);
        Ok(())
    })
    .await
}

#[tokio::test]
#[ignore = "requires a disposable local PostgreSQL database"]
async fn a_failed_requeue_rolls_back_the_approval_decision() -> TestResult {
    factory_schema::with_factory_pool("costrequeuerollback", |pool, _| async move {
        schema(&pool).await?;
        let project = id(1);
        seed_project(&pool, 1).await?;
        let budget = create_test_budget(&pool, 2, project, GRANT).await?;
        let identity = start(&pool, 10, project, "requeue-rollback", 500).await?;
        funded(&pool, &identity, project, Uuid::nil()).await?;
        let pending = approval(&pool, &identity, project, 200, Timestamp::now()).await?;
        assert_eq!(pending.budget_id, budget.id);
        sqlx::query(
            "UPDATE factory_pending_starts SET status='leased',lease_owner='other',\
             lease_expires_at=now()+interval '10 minutes' WHERE id=$1::uuid",
        )
        .bind(&identity.pending_start_id)
        .execute(&pool)
        .await?;
        {
            let mut tx = pool.begin().await?;
            approve_approval(
                &mut tx,
                work_item_funding::ORG,
                project,
                pending.approval_id,
                OWNER,
                pending.revision,
                "requeue-rollback-key",
                "request-hash",
            )
            .await?;
            let requeued = requeue_approved_start(
                &mut tx,
                work_item_funding::ORG,
                project,
                pending.approval_id,
            )
            .await;
            assert!(matches!(requeued, Err(CostError::EnforcementUnavailable)));
            tx.rollback().await?;
        }
        let status: String = sqlx::query_scalar(
            "SELECT status FROM factory_cost_approvals WHERE id=$1",
        )
        .bind(pending.approval_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(status, "pending");
        let decided: Option<sqlx::types::chrono::DateTime<sqlx::types::chrono::Utc>> = sqlx::query_scalar(
            "SELECT decided_at FROM factory_cost_approvals WHERE id=$1",
        )
        .bind(pending.approval_id)
        .fetch_one(&pool)
        .await?;
        assert!(decided.is_none());
        let saved: i64 = sqlx::query_scalar(
            "SELECT count(*)::bigint FROM factory_cost_idempotency WHERE idempotency_key=$1",
        )
        .bind("requeue-rollback-key")
        .fetch_one(&pool)
        .await?;
        assert_eq!(saved, 0);
        Ok(())
    })
    .await
}

#[tokio::test]
#[ignore = "requires a disposable local PostgreSQL database"]
async fn approving_sets_a_fifteen_minute_expiry_and_twenty_percent_headroom() -> TestResult {
    factory_schema::with_factory_pool("costapprovalwindow", |pool, _| async move {
        schema(&pool).await?;
        let project = id(1);
        seed_project(&pool, 1).await?;
        create_test_budget(&pool, 2, project, GRANT).await?;
        let identity = start(&pool, 10, project, "approval-window", 500).await?;
        funded(&pool, &identity, project, Uuid::nil()).await?;
        let pending = approval(&pool, &identity, project, 200, Timestamp::now()).await?;
        assert_eq!(pending.requested_limit, 200);
        fail_for_approval(&pool, &identity).await?;
        let decision = {
            let mut tx = pool.begin().await?;
            let decision = approve_approval(
                &mut tx,
                work_item_funding::ORG,
                project,
                pending.approval_id,
                OWNER,
                pending.revision,
                "approval-window-key",
                "request-hash",
            )
            .await?;
            tx.commit().await?;
            decision
        };
        let decided_at = decision.approval.decided_at.expect("decision timestamp");
        assert_eq!(
            decision.approval.expires_at.as_second() - decided_at.as_second(),
            900
        );
        assert_eq!(
            decision.approval.expires_at.subsec_nanosecond(),
            decided_at.subsec_nanosecond()
        );
        let next = start(&pool, 30, project, "approval-window-next", 500).await?;
        let requested = {
            let mut tx = pool.begin().await?;
            let requested = authorize_or_request_dispatch_in(
                &mut tx,
                &next,
                context(project, Uuid::nil(), Timestamp::now()),
            )
            .await?;
            tx.rollback().await?;
            requested
        };
        let DispatchAuthorization::ApprovalRequired(requested) = requested else {
            panic!("a full budget must request an increase");
        };
        assert_eq!(requested.current_limit, GRANT);
        let required = GRANT + GRANT;
        let increase = required - GRANT;
        let headroom = (increase + 4) / 5;
        assert_eq!(requested.requested_limit, required + headroom.max(1));
        Ok(())
    })
    .await
}

#[tokio::test]
#[ignore = "requires a disposable local PostgreSQL database"]
async fn an_approved_budget_is_not_consumed_while_another_budget_needs_approval() -> TestResult {
    factory_schema::with_factory_pool("costmultibudget", |pool, _| async move {
        schema(&pool).await?;
        let project = id(1);
        seed_project(&pool, 1).await?;
        let money = create_test_budget(&pool, 2, project, GRANT / 2).await?;
        let calls = {
            let mut tx = pool.begin().await?;
            let budget = create_budget(
                &mut tx,
                work_item_funding::ORG,
                project,
                &BudgetInput {
                    id: id(3),
                    owner_id: OWNER.into(),
                    goal_id: None,
                    tier: "mid".into(),
                    unit: "calls".into(),
                    period: "daily".into(),
                    limit_amount: 1,
                },
                Timestamp::now(),
            )
            .await?;
            tx.commit().await?;
            budget
        };
        let identity = start(&pool, 10, project, "multi-budget", 500).await?;
        sqlx::query(
            "INSERT INTO factory_cost_calls \
             (id,budget_id,pending_start_id,work_item_generation,attempt_ordinal,call_number,org_id,project_id,role,tier,requested_at,expires_at,cap,state,actual,actual_at,external_reference,settled_at) \
             VALUES ($1,$2,$3::uuid,$4,$5,1,$6,$7,'worker','mid',now(),now()+interval '7 days',1,'settled',1,now(),'prior-call',now())",
        )
        .bind(Uuid::new_v4())
        .bind(calls.id)
        .bind(&identity.pending_start_id)
        .bind(identity.work_item_generation)
        .bind(identity.attempt_ordinal)
        .bind(work_item_funding::ORG)
        .bind(project)
        .execute(&pool)
        .await?;
        let pending = {
            let mut tx = pool.begin().await?;
            let requested = authorize_or_request_dispatch_in(
                &mut tx,
                &identity,
                context(project, Uuid::nil(), Timestamp::now()),
            )
            .await?;
            tx.commit().await?;
            let DispatchAuthorization::ApprovalRequired(pending) = requested else {
                panic!("two exhausted budgets must request approval");
            };
            pending
        };
        assert_eq!(pending.budget_id, money.id);
        fail_for_approval(&pool, &identity).await?;
        approve(&pool, project, &pending, "multi-budget-approve").await?;
        lease_again(&pool, &identity).await?;
        let mut identity = identity;
        identity.claim_generation += 1;
        let second = {
            let mut tx = pool.begin().await?;
            let requested = authorize_or_request_dispatch_in(
                &mut tx,
                &identity,
                context(project, pending.approval_id, Timestamp::now()),
            )
            .await?;
            tx.rollback().await?;
            requested
        };
        let DispatchAuthorization::ApprovalRequired(second) = second else {
            panic!("the calls budget still needs approval");
        };
        assert_eq!(second.budget_id, calls.id);
        assert_eq!(second.current_limit, 1);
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
async fn approval_sizing_includes_agent_call_spend() -> TestResult {
    factory_schema::with_factory_pool("costagentapproval", |pool, _| async move {
        schema_with_agent_calls(&pool).await?;
        let project = id(1);
        seed_project(&pool, 1).await?;
        let budget = create_test_budget_unit(&pool, 2, project, "microUsd", "mid", 100).await?;
        let identity = start(&pool, 10, project, "agent-approval", 500).await?;
        insert_agent_call(&pool, budget.id, 20, "mid", "settled", 90, Some(90), now_dt()).await?;
        let requested = {
            let mut tx = pool.begin().await?;
            let requested = request_increase(
                &mut tx,
                &identity,
                context(project, Uuid::nil(), Timestamp::now()),
                120,
                "agent calls consumed most of the budget",
            )
            .await?;
            tx.commit().await?;
            requested
        };
        assert_eq!(requested.budget_id, budget.id);
        assert_eq!(requested.current_limit, 100);
        assert_eq!(requested.requested_limit, 184);
        assert_eq!(requested.spent, Some(90));
        Ok(())
    })
    .await
}
