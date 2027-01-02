use std::sync::Arc;

use chrono::Duration;
use jiff::Timestamp;
use scarlett_runtime::pg::{
    cost_approvals::{DispatchAuthorization, approve_approval, authorize_or_request_dispatch_in},
    cost_control::CostError,
    cost_provider_calls::{reserve_provider_call_in, settle_provider_call_in},
    work_item_funding::AttemptIdentity,
};
use sqlx::{
    PgPool,
    types::chrono::{DateTime, Utc},
};
use tokio::sync::Barrier;
use uuid::Uuid;

use super::super::{factory_schema, work_item_funding};
use super::{
    GRANT, OWNER, REQUESTER, TestResult, budget_snapshot, context, create_test_budget,
    create_test_budget_unit, id, seed_project, start,
};

const LEGACY: &str = include_str!("../../../../../migrations/0451-cost-controls.sql");
const UPGRADE: &str = include_str!("../../../../../migrations/0462-cost-dispatch-approval.sql");

async fn legacy_schema(pool: &PgPool) -> TestResult {
    work_item_funding::schema_setup(pool).await?;
    sqlx::raw_sql(
        "CREATE TABLE projects (\
         id uuid PRIMARY KEY, org_id text NOT NULL, created_by text NOT NULL, \
         name text NOT NULL, created_at timestamptz NOT NULL, updated_at timestamptz NOT NULL)",
    )
    .execute(pool)
    .await?;
    sqlx::raw_sql(LEGACY).execute(pool).await?;
    sqlx::raw_sql(include_str!("../../../../../migrations/0560-budget-revisions.sql")).execute(pool).await?;
    Ok(())
}

fn now_micros() -> DateTime<Utc> {
    let now = Utc::now();
    DateTime::from_timestamp(now.timestamp(), now.timestamp_subsec_nanos() / 1_000 * 1_000)
        .expect("current time is a valid timestamp")
}

async fn apply_upgrade(pool: &PgPool) -> TestResult {
    sqlx::raw_sql(UPGRADE).execute(pool).await?;
    sqlx::raw_sql(include_str!("../../../../../migrations/0620-budget-nodes.sql")).execute(pool).await?;
    sqlx::raw_sql(include_str!("../../../../../migrations/0555-goal-budget-states.sql").replace("public.", "").as_str()).execute(pool).await?;
    sqlx::raw_sql("CREATE TABLE IF NOT EXISTS factory_board_items (id uuid,org_id text,factory_project_id text,work_item_id text,metadata jsonb)").execute(pool).await?;
    Ok(())
}

async fn count(pool: &PgPool, table: &str) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar(&format!("SELECT count(*)::bigint FROM {table}"))
        .fetch_one(pool)
        .await
}

async fn insert_pending(
    pool: &PgPool,
    approval_id: Uuid,
    budget_id: Uuid,
    project: Uuid,
    identity: &AttemptIdentity,
    created_at: DateTime<Utc>,
    expires_at: Option<DateTime<Utc>>,
) -> TestResult {
    sqlx::query(
        "INSERT INTO factory_cost_approvals \
         (id,org_id,project_id,budget_id,owner_id,requested_by,current_limit,requested_limit,\
          spent,blocked_work_item_ids,reason,pending_start_id,created_at,expires_at) \
         VALUES ($1,$2,$3,$4,$5,$6,10,100,0,$7,'upgrade fixture',$8::uuid,$9,$10)",
    )
    .bind(approval_id)
    .bind(work_item_funding::ORG)
    .bind(project)
    .bind(budget_id)
    .bind(OWNER)
    .bind(REQUESTER)
    .bind(serde_json::json!([identity.work_item_id]))
    .bind(&identity.pending_start_id)
    .bind(created_at)
    .bind(expires_at)
    .execute(pool)
    .await?;
    Ok(())
}

async fn approval_state(
    pool: &PgPool,
    approval_id: Uuid,
) -> Result<(String, i64, Option<DateTime<Utc>>), sqlx::Error> {
    sqlx::query_as(
        "SELECT status,revision::bigint,expires_at FROM factory_cost_approvals WHERE id=$1",
    )
    .bind(approval_id)
    .fetch_one(pool)
    .await
}

async fn request_dispatch(
    pool: &PgPool,
    identity: &AttemptIdentity,
    project: Uuid,
) -> Result<DispatchAuthorization, CostError> {
    let mut tx = pool.begin().await?;
    match authorize_or_request_dispatch_in(
        &mut tx,
        identity,
        context(project, Uuid::nil(), Timestamp::now()),
    )
    .await
    {
        Ok(result) => {
            tx.commit().await?;
            Ok(result)
        }
        Err(error) => {
            tx.rollback().await?;
            Err(error)
        }
    }
}

#[tokio::test]
#[ignore = "requires a disposable local PostgreSQL database"]
async fn upgrade_0462_preserves_legacy_pending_rows_across_different_budgets() -> TestResult {
    factory_schema::with_factory_pool("costupgradehistory", |pool, _| async move {
        legacy_schema(&pool).await?;
        let project = id(1);
        seed_project(&pool, 1).await?;
        let money = create_test_budget(&pool, 2, project, 10).await?;
        let calls = create_test_budget_unit(&pool, 3, project, "calls", "mid", 1).await?;
        let identity = start(&pool, 10, project, "upgrade-history", 500).await?;
        sqlx::query(
            "INSERT INTO factory_cost_calls \
             (id,budget_id,pending_start_id,work_item_generation,attempt_ordinal,call_number,\
              org_id,project_id,role,tier,requested_at,expires_at,cap,state,actual,actual_at,\
              external_reference,settled_at) \
             VALUES ($1,$2,$3::uuid,$4,$5,1,$6,$7,'worker','mid',now(),now()+interval '7 days',\
              1,'settled',1,now(),'upgrade-prior-call',now())",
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
        let created = now_micros() - Duration::minutes(1);
        insert_pending(&pool, id(20), money.id, project, &identity, created, None).await?;
        insert_pending(
            &pool,
            id(21),
            calls.id,
            project,
            &identity,
            created,
            Some(now_micros() + Duration::hours(1)),
        )
        .await?;

        apply_upgrade(&pool).await?;

        let (status, revision, expires_at) = approval_state(&pool, id(20)).await?;
        assert_eq!((status.as_str(), revision), ("pending", 1));
        assert_eq!(expires_at, Some(created + Duration::minutes(15)));
        let (status, revision, _) = approval_state(&pool, id(21)).await?;
        assert_eq!((status.as_str(), revision), ("pending", 1));
        let defaults: (String, String, i64, Option<DateTime<Utc>>) = sqlx::query_as(
            "SELECT provider,model,grant_microusd,consumed_at \
             FROM factory_cost_approvals WHERE id=$1",
        )
        .bind(id(20))
        .fetch_one(&pool)
        .await?;
        assert_eq!(defaults, (String::new(), String::new(), 0, None));
        assert_eq!(count(&pool, "factory_cost_approval_consumptions").await?, 0);
        assert_eq!(count(&pool, "factory_cost_dispatch_context").await?, 0);
        assert_eq!(count(&pool, "factory_cost_attempt_grants").await?, 0);

        let authorization = {
            let mut tx = pool.begin().await?;
            let result = authorize_or_request_dispatch_in(
                &mut tx,
                &identity,
                context(project, Uuid::nil(), Timestamp::now()),
            )
            .await?;
            tx.commit().await?;
            result
        };
        assert!(matches!(
            authorization,
            DispatchAuthorization::ApprovalRequired(_)
        ));
        assert_eq!(count(&pool, "factory_cost_approvals").await?, 2);
        assert_eq!(count(&pool, "factory_cost_approval_consumptions").await?, 0);
        assert_eq!(count(&pool, "factory_cost_dispatch_context").await?, 0);
        assert_eq!(count(&pool, "factory_cost_attempt_grants").await?, 0);
        assert_eq!(budget_snapshot(&pool, project, money.id).await?.spent, Some(0));
        assert_eq!(budget_snapshot(&pool, project, money.id).await?.reserved, 0);
        assert_eq!(budget_snapshot(&pool, project, calls.id).await?.spent, Some(1));
        assert_eq!(budget_snapshot(&pool, project, calls.id).await?.reserved, 0);
        for (approval_id, budget_id, current_limit, requested_limit) in [
            (id(20), money.id, 10, 94),
            (id(21), calls.id, 1, 3),
        ] {
            let row: (Uuid, i64, i64, i64, String, String, i64) = sqlx::query_as(
                "SELECT budget_id,current_limit,requested_limit,revision::bigint,provider,model,grant_microusd \
                 FROM factory_cost_approvals WHERE id=$1",
            )
            .bind(approval_id)
            .fetch_one(&pool)
            .await?;
            assert_eq!(
                row,
                (
                    budget_id,
                    current_limit,
                    requested_limit,
                    2,
                    "test-provider".into(),
                    "test-model".into(),
                    GRANT,
                )
            );
            let decision = {
                let mut tx = pool.begin().await?;
                let decision = approve_approval(
                    &mut tx,
                    work_item_funding::ORG,
                    project,
                    approval_id,
                    OWNER,
                    row.3,
                    &format!("upgrade-history-{approval_id}"),
                    "upgrade-history-hash",
                )
                .await?;
                tx.commit().await?;
                decision
            };
            assert_eq!(decision.approval.status, "approved");
        }
        for _ in 0..2 {
            let mut tx = pool.begin().await?;
            let authorized = authorize_or_request_dispatch_in(
                &mut tx,
                &identity,
                context(project, Uuid::nil(), Timestamp::now()),
            )
            .await?;
            assert!(matches!(authorized, DispatchAuthorization::Authorized));
            tx.commit().await?;
        }
        assert_eq!(count(&pool, "factory_cost_approvals").await?, 2);
        assert_eq!(count(&pool, "factory_cost_approval_consumptions").await?, 2);
        assert_eq!(count(&pool, "factory_cost_dispatch_context").await?, 1);
        let grants: Vec<(Uuid, i64, i64)> = sqlx::query_as(
            "SELECT budget_id,amount,remaining FROM factory_cost_attempt_grants ORDER BY budget_id",
        )
        .fetch_all(&pool)
        .await?;
        assert_eq!(grants, vec![(money.id, GRANT, GRANT)]);
        assert_eq!(budget_snapshot(&pool, project, money.id).await?.spent, Some(0));
        assert_eq!(budget_snapshot(&pool, project, money.id).await?.reserved, GRANT);
        assert_eq!(budget_snapshot(&pool, project, calls.id).await?.spent, Some(1));
        assert_eq!(budget_snapshot(&pool, project, calls.id).await?.reserved, 0);
        Ok(())
    })
    .await
}

#[tokio::test]
#[ignore = "requires a disposable local PostgreSQL database"]
async fn upgrade_0462_preserves_duplicate_pending_history_without_authorizing_it() -> TestResult {
    factory_schema::with_factory_pool("costupgradeduplicates", |pool, _| async move {
        legacy_schema(&pool).await?;
        let project = id(1);
        seed_project(&pool, 1).await?;
        let budget = create_test_budget(&pool, 2, project, 10).await?;
        let identity = start(&pool, 10, project, "upgrade-duplicates", 500).await?;
        let created = now_micros() - Duration::minutes(1);
        insert_pending(&pool, id(20), budget.id, project, &identity, created, None).await?;
        sqlx::raw_sql("DROP INDEX factory_cost_approvals_blocked_start_unique")
            .execute(&pool)
            .await?;
        insert_pending(&pool, id(21), budget.id, project, &identity, created, None).await?;

        apply_upgrade(&pool).await?;
        assert_eq!(count(&pool, "factory_cost_approvals").await?, 2);
        for (approval_id, status, revision) in [(id(20), "expired", 2), (id(21), "pending", 1)] {
            let (actual_status, actual_revision, expires_at) =
                approval_state(&pool, approval_id).await?;
            assert_eq!(
                (actual_status.as_str(), actual_revision),
                (status, revision)
            );
            assert_eq!(expires_at, Some(created + Duration::minutes(15)));
        }
        assert_eq!(count(&pool, "factory_cost_approval_consumptions").await?, 0);
        assert_eq!(count(&pool, "factory_cost_dispatch_context").await?, 0);
        assert_eq!(count(&pool, "factory_cost_attempt_grants").await?, 0);

        let authorization = {
            let mut tx = pool.begin().await?;
            let result = authorize_or_request_dispatch_in(
                &mut tx,
                &identity,
                context(project, Uuid::nil(), Timestamp::now()),
            )
            .await?;
            tx.commit().await?;
            result
        };
        assert!(matches!(
            authorization,
            DispatchAuthorization::ApprovalRequired(_)
        ));
        assert_eq!(count(&pool, "factory_cost_approvals").await?, 2);
        assert_eq!(count(&pool, "factory_cost_approval_consumptions").await?, 0);
        assert_eq!(count(&pool, "factory_cost_dispatch_context").await?, 0);
        assert_eq!(count(&pool, "factory_cost_attempt_grants").await?, 0);

        let revision: i64 =
            sqlx::query_scalar("SELECT revision::bigint FROM factory_cost_approvals WHERE id=$1")
                .bind(id(21))
                .fetch_one(&pool)
                .await?;
        let decision = {
            let mut tx = pool.begin().await?;
            let decision = approve_approval(
                &mut tx,
                work_item_funding::ORG,
                project,
                id(21),
                OWNER,
                revision,
                "upgrade-duplicate-approve",
                "upgrade-duplicate-hash",
            )
            .await?;
            tx.commit().await?;
            decision
        };
        assert_eq!(decision.approval.status, "approved");

        for _ in 0..2 {
            let mut tx = pool.begin().await?;
            let authorized = authorize_or_request_dispatch_in(
                &mut tx,
                &identity,
                context(project, Uuid::nil(), Timestamp::now()),
            )
            .await?;
            assert!(matches!(authorized, DispatchAuthorization::Authorized));
            tx.commit().await?;
        }
        assert_eq!(count(&pool, "factory_cost_approvals").await?, 2);
        assert_eq!(count(&pool, "factory_cost_approval_consumptions").await?, 1);
        assert_eq!(count(&pool, "factory_cost_dispatch_context").await?, 1);
        let grants: Vec<(i64, i64)> = sqlx::query_as(
            "SELECT amount,remaining FROM factory_cost_attempt_grants WHERE budget_id=$1",
        )
        .bind(budget.id)
        .fetch_all(&pool)
        .await?;
        assert_eq!(grants, vec![(GRANT, GRANT)]);
        let survivor: (String, bool) = sqlx::query_as(
            "SELECT status,consumed_at IS NOT NULL FROM factory_cost_approvals WHERE id=$1",
        )
        .bind(id(21))
        .fetch_one(&pool)
        .await?;
        assert_eq!(survivor, ("approved".into(), true));
        assert_eq!(approval_state(&pool, id(20)).await?.0, "expired");
        assert_eq!(
            sqlx::query_scalar::<_, i64>(
                "SELECT count(*)::bigint FROM factory_cost_approvals WHERE status='pending'",
            )
            .fetch_one(&pool)
            .await?,
            0
        );
        assert_eq!(
            budget_snapshot(&pool, project, budget.id).await?.spent,
            Some(0)
        );
        assert_eq!(
            budget_snapshot(&pool, project, budget.id).await?.reserved,
            GRANT
        );
        let expiry_identity = start(&pool, 11, project, "upgrade-duplicates-expiry", 501).await?;
        insert_pending(
            &pool,
            id(22),
            budget.id,
            project,
            &expiry_identity,
            created,
            Some(now_micros() - Duration::seconds(1)),
        )
        .await?;
        let expired = {
            let mut tx = pool.begin().await?;
            let result = authorize_or_request_dispatch_in(
                &mut tx,
                &expiry_identity,
                context(project, Uuid::nil(), Timestamp::now()),
            )
            .await?;
            tx.commit().await?;
            result
        };
        let DispatchAuthorization::ApprovalRequired(replacement) = expired else {
            panic!("expired legacy approval was not replaced");
        };
        assert_ne!(replacement.approval_id, id(22));
        assert_eq!(approval_state(&pool, id(22)).await?.0, "expired");
        assert_eq!(
            approval_state(&pool, replacement.approval_id).await?.0,
            "pending"
        );
        assert_eq!(
            sqlx::query_scalar::<_, i64>(
                "SELECT count(*)::bigint FROM factory_cost_approvals WHERE status='pending'",
            )
            .fetch_one(&pool)
            .await?,
            1
        );
        assert_eq!(count(&pool, "factory_cost_approvals").await?, 4);
        Ok(())
    })
    .await
}

#[tokio::test]
#[ignore = "requires a disposable local PostgreSQL database"]
async fn upgrade_0462_racing_requests_replace_expired_legacy_pending_once() -> TestResult {
    factory_schema::with_factory_pool("costupgraderace", |pool, _| async move {
        legacy_schema(&pool).await?;
        let project = id(1);
        seed_project(&pool, 1).await?;
        let budget = create_test_budget(&pool, 2, project, 10).await?;
        let identity = start(&pool, 10, project, "upgrade-race", 500).await?;
        insert_pending(
            &pool,
            id(20),
            budget.id,
            project,
            &identity,
            now_micros() - Duration::minutes(20),
            Some(now_micros() - Duration::minutes(1)),
        )
        .await?;
        sqlx::raw_sql(
            "ALTER INDEX factory_cost_approvals_blocked_start_unique \
             RENAME TO factory_cost_approvals_start_pending_unique",
        )
        .execute(&pool)
        .await?;
        apply_upgrade(&pool).await?;

        let barrier = Arc::new(Barrier::new(3));
        let mut tasks = Vec::new();
        for _ in 0..2 {
            let pool = pool.clone();
            let identity = identity.clone();
            let barrier = barrier.clone();
            tasks.push(tokio::spawn(async move {
                barrier.wait().await;
                request_dispatch(&pool, &identity, project).await
            }));
        }
        barrier.wait().await;
        let first = tasks.remove(0).await??;
        let second = tasks.remove(0).await??;
        let DispatchAuthorization::ApprovalRequired(first) = first else {
            panic!("first racing request did not require approval");
        };
        let DispatchAuthorization::ApprovalRequired(second) = second else {
            panic!("second racing request did not require approval");
        };
        assert_eq!(first.approval_id, second.approval_id);
        assert_ne!(first.approval_id, id(20));
        assert_eq!(approval_state(&pool, id(20)).await?.0, "expired");
        let pending: Vec<Uuid> =
            sqlx::query_scalar("SELECT id FROM factory_cost_approvals WHERE status='pending'")
                .fetch_all(&pool)
                .await?;
        assert_eq!(pending, vec![first.approval_id]);

        let decision = {
            let mut tx = pool.begin().await?;
            let decision = approve_approval(
                &mut tx,
                work_item_funding::ORG,
                project,
                first.approval_id,
                OWNER,
                first.revision,
                "upgrade-race-approve",
                "upgrade-race-hash",
            )
            .await?;
            tx.commit().await?;
            decision
        };
        assert_eq!(decision.approval.status, "approved");

        let barrier = Arc::new(Barrier::new(3));
        let mut tasks = Vec::new();
        for _ in 0..2 {
            let pool = pool.clone();
            let identity = identity.clone();
            let barrier = barrier.clone();
            tasks.push(tokio::spawn(async move {
                barrier.wait().await;
                request_dispatch(&pool, &identity, project).await
            }));
        }
        barrier.wait().await;
        for task in tasks {
            assert!(matches!(task.await??, DispatchAuthorization::Authorized));
        }
        assert_eq!(count(&pool, "factory_cost_approval_consumptions").await?, 1);
        assert_eq!(count(&pool, "factory_cost_dispatch_context").await?, 1);
        assert_eq!(count(&pool, "factory_cost_attempt_grants").await?, 1);
        assert_eq!(count(&pool, "factory_cost_approvals").await?, 2);
        Ok(())
    })
    .await
}

#[tokio::test]
#[ignore = "requires a disposable local PostgreSQL database"]
async fn upgrade_0462_retries_interrupted_install_without_double_authorization_or_settlement()
-> TestResult {
    factory_schema::with_factory_pool("costupgraderetry", |pool, _| async move {
        legacy_schema(&pool).await?;
        let project = id(1);
        seed_project(&pool, 1).await?;
        let budget = create_test_budget(&pool, 2, project, 10).await?;
        let identity = start(&pool, 10, project, "upgrade-retry", 500).await?;
        let created = now_micros() - Duration::minutes(1);
        insert_pending(&pool, id(20), budget.id, project, &identity, created, None).await?;

        let split = UPGRADE
            .find("ALTER TABLE factory_cost_dispatch_context")
            .expect("upgrade split point");
        let mut interrupted = pool.begin().await?;
        sqlx::raw_sql(&UPGRADE[..split])
            .execute(&mut *interrupted)
            .await?;
        let failure = sqlx::raw_sql("SELECT * FROM table_that_does_not_exist")
            .execute(&mut *interrupted)
            .await;
        interrupted.rollback().await?;
        assert!(failure.is_err());
        assert_eq!(approval_state(&pool, id(20)).await?.2, None);
        let consumption_table_missing: bool =
            sqlx::query_scalar("SELECT to_regclass('factory_cost_approval_consumptions') IS NULL")
                .fetch_one(&pool)
                .await?;
        assert!(consumption_table_missing);

        apply_upgrade(&pool).await?;
        apply_upgrade(&pool).await?;
        assert_eq!(count(&pool, "factory_cost_approvals").await?, 1);
        assert_eq!(count(&pool, "factory_cost_approval_consumptions").await?, 0);
        let (status, revision, expires_at) = approval_state(&pool, id(20)).await?;
        assert_eq!((status.as_str(), revision), ("pending", 1));
        assert_eq!(expires_at, Some(created + Duration::minutes(15)));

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
                panic!("the upgraded legacy approval must still gate dispatch");
            };
            pending
        };
        assert_eq!(pending.approval_id, id(20));
        assert_eq!(count(&pool, "factory_cost_approvals").await?, 1);
        let decision = {
            let mut tx = pool.begin().await?;
            let decision = approve_approval(
                &mut tx,
                work_item_funding::ORG,
                project,
                id(20),
                OWNER,
                pending.revision,
                "upgrade-approve",
                "upgrade-hash",
            )
            .await?;
            tx.commit().await?;
            decision
        };
        assert_eq!(decision.approval.status, "approved");

        for _ in 0..2 {
            let mut tx = pool.begin().await?;
            let authorized = authorize_or_request_dispatch_in(
                &mut tx,
                &identity,
                context(project, id(20), Timestamp::now()),
            )
            .await?;
            assert!(matches!(authorized, DispatchAuthorization::Authorized));
            tx.commit().await?;
        }
        assert_eq!(count(&pool, "factory_cost_dispatch_context").await?, 1);
        assert_eq!(count(&pool, "factory_cost_approval_consumptions").await?, 1);
        let grants: Vec<(i64, i64)> = sqlx::query_as(
            "SELECT amount,remaining FROM factory_cost_attempt_grants WHERE budget_id=$1",
        )
        .bind(budget.id)
        .fetch_all(&pool)
        .await?;
        assert_eq!(grants, vec![(GRANT, GRANT)]);

        let ticket = "upgrade-provider-call";
        let mut interrupted = pool.begin().await?;
        reserve_provider_call_in(
            &mut interrupted,
            ticket,
            &identity,
            1,
            GRANT,
            Timestamp::now(),
        )
        .await?;
        interrupted.rollback().await?;
        assert_eq!(count(&pool, "factory_cost_calls").await?, 0);
        let mut tx = pool.begin().await?;
        reserve_provider_call_in(&mut tx, ticket, &identity, 1, GRANT, Timestamp::now()).await?;
        tx.commit().await?;
        let reserved: Vec<(String, i64)> =
            sqlx::query_as("SELECT state,cap FROM factory_cost_calls WHERE external_reference=$1")
                .bind(ticket)
                .fetch_all(&pool)
                .await?;
        assert_eq!(reserved, vec![("reserved".into(), GRANT)]);
        assert_eq!(
            budget_snapshot(&pool, project, budget.id).await?.reserved,
            GRANT
        );

        for _ in 0..2 {
            let mut tx = pool.begin().await?;
            settle_provider_call_in(&mut tx, &identity, ticket, 25, true).await?;
            tx.commit().await?;
        }
        let settled: Vec<(String, i64)> = sqlx::query_as(
            "SELECT state,actual FROM factory_cost_calls WHERE external_reference=$1",
        )
        .bind(ticket)
        .fetch_all(&pool)
        .await?;
        assert_eq!(settled, vec![("settled".into(), 25)]);
        let remaining: i64 = sqlx::query_scalar(
            "SELECT remaining FROM factory_cost_attempt_grants WHERE budget_id=$1",
        )
        .bind(budget.id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(remaining, GRANT - 25);
        assert_eq!(count(&pool, "factory_cost_approval_consumptions").await?, 1);
        assert_eq!(count(&pool, "factory_cost_dispatch_context").await?, 1);
        let snapshot = budget_snapshot(&pool, project, budget.id).await?;
        assert_eq!(snapshot.spent, Some(25));
        assert_eq!(snapshot.reserved, GRANT - 25);

        apply_upgrade(&pool).await?;
        assert_eq!(count(&pool, "factory_cost_approvals").await?, 1);
        assert_eq!(count(&pool, "factory_cost_approval_consumptions").await?, 1);
        assert_eq!(count(&pool, "factory_cost_calls").await?, 1);
        let snapshot = budget_snapshot(&pool, project, budget.id).await?;
        assert_eq!(snapshot.spent, Some(25));
        assert_eq!(snapshot.reserved, GRANT - 25);
        Ok(())
    })
    .await
}
