use std::{error::Error, sync::Arc};

use jiff::Timestamp;
use scarlett_runtime::pg::{
    cost_approvals::{
        CostApproval, DispatchAuthorization, approve_approval,
        authorize_or_request_dispatch_in, requeue_approved_start,
    },
    cost_control::{BudgetInput, CostError, create_budget, get_budget},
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
    GRANT, OWNER, TestResult, approval, approve, authorize, budget_snapshot, context,
    create_test_budget, fail_for_approval, funded, id, lease_again, schema, seed_project, start,
};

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
