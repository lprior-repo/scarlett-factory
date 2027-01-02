use std::sync::Arc;

use scarlett_runtime::flow::store::{
    budget, delete, group, inbox, runs, shard, turn,
    types::{Lease, QueuedStep, Record, Repeat, Save, ShardLease},
};
use sqlx::{PgPool, Row};
use tokio::sync::Barrier;
use uuid::Uuid;

async fn start(pool: &PgPool, project: &str, key: &str) -> Result<Uuid, sqlx::Error> {
    crate::seed_run(pool, project, key, "{}", 1, "{\"input\":1}", None).await
}

async fn owner(pool: &PgPool, project: &str) -> Result<ShardLease, sqlx::Error> {
    let shard_id = shard::provision(pool, 1).await?[shard::for_project(project) as usize];
    shard::claim(pool, shard_id, "budget-owner", &[1], 30_000)
        .await?
        .ok_or_else(|| sqlx::Error::Protocol("missing shard lease".into()))
}

async fn view(pool: &PgPool, lease: &ShardLease, run_id: Uuid) -> Result<Lease, sqlx::Error> {
    runs::view(pool, lease, run_id)
        .await?
        .ok_or_else(|| sqlx::Error::Protocol("missing run view".into()))
}

async fn message(
    pool: &PgPool,
    shard_lease: &ShardLease,
    run_id: Uuid,
) -> Result<i64, sqlx::Error> {
    inbox::gather(pool, shard_lease, 100)
        .await?
        .into_iter()
        .find(|(message_run, _)| *message_run == run_id)
        .map(|(_, message)| message.id)
        .ok_or_else(|| sqlx::Error::Protocol("missing inbox".into()))
}

fn save_for(message: i64, reserve: i64) -> Save {
    Save {
        applied: vec![message],
        records: vec![Record {
            origin: "host".into(),
            body: format!("{{\"reserved\":{reserve}}}"),
        }],
        steps: vec![QueuedStep {
            firing: 1,
            attempt: 0,
            queue: "cpu".into(),
            body: "{}".into(),
            machine: "machine-a".into(),
            repeat: Repeat::Safe,
        }],
        reserve,
        snapshot: None,
        ..Save::default()
    }
}

fn model_save(message: i64, reserve: i64, finish: bool) -> Save {
    let mut save = save_for(message, reserve);
    save.steps[0].queue = "model".into();
    save.reservations = vec![(1, 0, reserve)];
    if finish {
        save.applied.clear();
        save.finish = Some(("cancelled".into(), "{}".into()));
    }
    save
}

async fn settle_model(pool: &PgPool, project: &str, charge: Option<i64>) -> Result<(i64, i64), sqlx::Error> {
    sqlx::query("INSERT INTO flow.budget (project_id,ceiling) VALUES ($1,100)")
        .bind(project)
        .execute(pool)
        .await?;
    let run = start(pool, project, "model").await?;
    let shard_lease = owner(pool, project).await?;
    let lease = view(pool, &shard_lease, run).await?;
    assert!(turn::save(pool, &lease, &model_save(message(pool, &shard_lease, run).await?, 40, false)).await?);
    if let Some(charge) = charge {
        sqlx::query("INSERT INTO flow.model_receipt (run_id,execution,firing,attempt,cost_microusd) VALUES ($1,0,1,0,NULLIF($2::bigint,-1))")
            .bind(run)
            .bind(charge)
            .execute(pool)
            .await?;
    }
    let lease = view(pool, &shard_lease, run).await?;
    assert!(turn::save(pool, &lease, &model_save(0, 0, true)).await?);
    let balance = sqlx::query_as("SELECT reserved,spent FROM flow.budget WHERE project_id=$1")
        .bind(project)
        .fetch_one(pool)
        .await?;
    assert!(matches!(delete::remove_run(pool, project, run, false).await, Ok(delete::Removal::Removed)));
    assert_eq!(sqlx::query_as::<_, (i64, i64)>("SELECT reserved,spent FROM flow.budget WHERE project_id=$1")
        .bind(project)
        .fetch_one(pool)
        .await?, balance);
    Ok(balance)
}

async fn count(pool: &PgPool, table: &str, run_id: Uuid) -> Result<i64, sqlx::Error> {
    let row = sqlx::query(&format!(
        "SELECT count(*) AS n FROM flow.{table} WHERE run_id = $1"
    ))
    .bind(run_id)
    .fetch_one(pool)
    .await?;
    row.try_get("n")
}

#[tokio::test]
#[ignore]
async fn cancel_before_model_request_releases_the_whole_reservation() -> Result<(), sqlx::Error> {
    assert_eq!(settle_model(&super::fixture().await?.pool, "settle-unsent", None).await?, (0, 0));
    Ok(())
}

#[tokio::test]
#[ignore]
async fn known_model_charge_refunds_the_unused_reservation() -> Result<(), sqlx::Error> {
    assert_eq!(settle_model(&super::fixture().await?.pool, "settle-actual", Some(13)).await?, (0, 13));
    Ok(())
}

#[tokio::test]
#[ignore]
async fn uncertain_model_charge_keeps_the_full_reservation() -> Result<(), sqlx::Error> {
    assert_eq!(settle_model(&super::fixture().await?.pool, "settle-uncertain", Some(-1)).await?, (0, 40));
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn terminal_settlement_is_logged_once_and_preserves_other_reservations()
-> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let project = "settlement";
    let slot = shard::for_project(project);
    let id = shard::provision(pool, 1).await?[slot as usize];
    sqlx::query("INSERT INTO flow.budget (project_id,ceiling,reserved) VALUES ($1,20,5) ON CONFLICT (project_id) DO UPDATE SET ceiling = EXCLUDED.ceiling")
        .bind(project)
        .execute(pool)
        .await?;
    let lease = shard::claim(pool, id, "owner", &[1], 30_000)
        .await?
        .ok_or(sqlx::Error::RowNotFound)?;
    let run = runs::start_compiled(pool, project, "paid", "{}", b"{}", 1, "{}", None).await?;
    let first = view(pool, &lease, run).await?;
    let mut save = save_for(message(pool, &lease, run).await?, 7);
    save.steps.clear();
    assert!(turn::save(pool, &first, &save).await?);
    assert!(!turn::save(pool, &first, &save).await?);
    let balances = || {
        sqlx::query_as::<_, (i64, i64)>(
            "SELECT reserved, spent FROM flow.budget WHERE project_id = $1",
        )
        .bind(project)
        .fetch_one(pool)
    };
    assert_eq!(balances().await?, (12, 0));
    let last = view(pool, &lease, run).await?;
    save.applied.clear();
    save.records[0].body = r#"{"event":"finished"}"#.into();
    save.finish = Some(("success".into(), "{}".into()));
    save.reserve = 9;
    assert!(matches!(turn::save(pool, &last, &save).await,
        Err(sqlx::Error::Protocol(reason)) if reason == "budget_conflict"));
    assert_eq!(balances().await?, (12, 0));
    save.reserve = 3;
    assert!(turn::save(pool, &last, &save).await?);
    assert!(!turn::save(pool, &last, &save).await?);
    assert_eq!(balances().await?, (5, 10));
    assert_eq!(budget::remaining(pool, project).await?, Some(5));
    let logged: Vec<i64> = sqlx::query_scalar(
        "SELECT reserved_microusd FROM flow.record WHERE run_id = $1 ORDER BY first_seq",
    )
    .bind(run)
    .fetch_all(pool)
    .await?;
    assert_eq!(logged, [7, 3]);
    Ok(())
}

#[tokio::test]
#[ignore]
async fn concurrent_turns_race_for_last_allowance_and_loser_rolls_back() -> Result<(), sqlx::Error>
{
    let db = super::fixture().await?;
    let pool = &db.pool;
    sqlx::query(
        "INSERT INTO flow.budget (project_id, ceiling, reserved) VALUES ('race-budget', 5, 0) ON CONFLICT (project_id) DO UPDATE SET ceiling = EXCLUDED.ceiling",
    )
    .execute(pool)
    .await?;
    let run_a = start(pool, "race-budget", "a").await?;
    let run_b = start(pool, "race-budget", "b").await?;
    let shard_lease = owner(pool, "race-budget").await?;
    let lease_a = view(pool, &shard_lease, run_a).await?;
    let lease_b = view(pool, &shard_lease, run_b).await?;
    let message_a = message(pool, &shard_lease, run_a).await?;
    let message_b = message(pool, &shard_lease, run_b).await?;
    let barrier = Arc::new(Barrier::new(2));
    let barrier_a = Arc::clone(&barrier);
    let barrier_b = Arc::clone(&barrier);
    let (result_a, result_b) = tokio::join!(
        async {
            barrier_a.wait().await;
            turn::save(pool, &lease_a, &save_for(message_a, 5)).await
        },
        async {
            barrier_b.wait().await;
            turn::save(pool, &lease_b, &save_for(message_b, 5)).await
        }
    );
    let (winner, loser) = match (result_a, result_b) {
        (Ok(true), Err(sqlx::Error::Protocol(error))) if error == "budget_conflict" => {
            (run_a, run_b)
        }
        (Err(sqlx::Error::Protocol(error)), Ok(true)) if error == "budget_conflict" => {
            (run_b, run_a)
        }
        (left, right) => {
            return Err(sqlx::Error::Protocol(format!(
                "unexpected race results: {left:?}, {right:?}"
            )));
        }
    };
    assert_ne!(winner, loser);
    assert_eq!(count(pool, "record", loser).await?, 0);
    assert_eq!(count(pool, "step", loser).await?, 0);
    let reserved = sqlx::query_scalar::<_, i64>(
        "SELECT reserved FROM flow.budget WHERE project_id = 'race-budget'",
    )
    .fetch_one(pool)
    .await?;
    assert_eq!(reserved, 5);
    Ok(())
}

#[tokio::test]
#[ignore]
async fn conflicted_turn_retries_after_revised_balance() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    sqlx::query(
        "INSERT INTO flow.budget (project_id, ceiling, reserved) VALUES ('retry-budget', 0, 0) ON CONFLICT (project_id) DO UPDATE SET ceiling = EXCLUDED.ceiling",
    )
    .execute(pool)
    .await?;
    let run_id = start(pool, "retry-budget", "retry").await?;
    let shard_lease = owner(pool, "retry-budget").await?;
    let lease = view(pool, &shard_lease, run_id).await?;
    let message_id = message(pool, &shard_lease, run_id).await?;
    let save_value = save_for(message_id, 5);
    assert!(turn::save(pool, &lease, &save_value).await.is_err());
    assert_eq!(count(pool, "record", run_id).await?, 0);
    sqlx::query("UPDATE flow.budget SET ceiling = 5 WHERE project_id = 'retry-budget'")
        .execute(pool)
        .await?;
    assert!(turn::save(pool, &lease, &save_value).await?);
    assert_eq!(count(pool, "record", run_id).await?, 1);
    assert_eq!(count(pool, "step", run_id).await?, 1);
    Ok(())
}

#[tokio::test]
#[ignore]
async fn grouped_same_project_budget_conflict_saves_one_and_refreshes_one()
-> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let project = "group-budget-split";
    sqlx::query("INSERT INTO flow.budget (project_id, ceiling, reserved) VALUES ($1, 5, 0) ON CONFLICT (project_id) DO UPDATE SET ceiling = EXCLUDED.ceiling")
        .bind(project)
        .execute(pool)
        .await?;
    let run_a = start(pool, project, "a").await?;
    let run_b = start(pool, project, "b").await?;
    let shard_lease = owner(pool, project).await?;
    let lease_a = view(pool, &shard_lease, run_a).await?;
    let lease_b = view(pool, &shard_lease, run_b).await?;
    let save_a = save_for(message(pool, &shard_lease, run_a).await?, 5);
    let save_b = save_for(message(pool, &shard_lease, run_b).await?, 5);
    let result = group::commit(pool, &[(&lease_a, &save_a), (&lease_b, &save_b)]).await?;
    assert_eq!(result.saved.len(), 1);
    assert_eq!(result.refresh.len(), 1);
    assert!(result.saved.contains(&run_a));
    assert!(result.refresh.contains(&run_b));
    assert_eq!(count(pool, "record", run_a).await?, 1);
    assert_eq!(count(pool, "step", run_a).await?, 1);
    assert_eq!(count(pool, "inbox", run_a).await?, 1);
    assert_eq!(count(pool, "record", run_b).await?, 0);
    assert_eq!(count(pool, "step", run_b).await?, 0);
    assert_eq!(count(pool, "inbox", run_b).await?, 1);
    assert!(
        sqlx::query_scalar::<_, bool>(
            "SELECT applied_at IS NOT NULL FROM flow.inbox WHERE run_id = $1",
        )
        .bind(run_a)
        .fetch_one(pool)
        .await?
    );
    assert!(
        !sqlx::query_scalar::<_, bool>(
            "SELECT applied_at IS NOT NULL FROM flow.inbox WHERE run_id = $1",
        )
        .bind(run_b)
        .fetch_one(pool)
        .await?
    );
    assert_eq!(inbox::pending(pool, &lease_b).await?.len(), 1);
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT reserved FROM flow.budget WHERE project_id = $1")
            .bind(project)
            .fetch_one(pool)
            .await?,
        5
    );
    Ok(())
}

#[tokio::test]
#[ignore]
async fn project_reservation_refreshes_stale_group_owner_after_direct_save()
-> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let project = "direct-owner-budget";
    sqlx::query("INSERT INTO flow.budget (project_id, ceiling, reserved) VALUES ($1, 10, 0) ON CONFLICT (project_id) DO UPDATE SET ceiling = EXCLUDED.ceiling")
        .bind(project)
        .execute(pool)
        .await?;
    let direct_run = start(pool, project, "direct").await?;
    let owner_run = start(pool, project, "owner").await?;
    let shard_lease = owner(pool, project).await?;
    let stale_owner_lease = view(pool, &shard_lease, owner_run).await?;
    let direct_lease = view(pool, &shard_lease, direct_run).await?;
    let direct_save = save_for(message(pool, &shard_lease, direct_run).await?, 5);
    assert!(turn::save(pool, &direct_lease, &direct_save).await?);
    assert_eq!(count(pool, "record", direct_run).await?, 1);
    assert_eq!(count(pool, "step", direct_run).await?, 1);
    let reserved =
        sqlx::query_scalar::<_, i64>("SELECT reserved FROM flow.budget WHERE project_id = $1")
            .bind(project)
            .fetch_one(pool)
            .await?;
    assert_eq!(reserved, 5);
    let stale_save = save_for(message(pool, &shard_lease, owner_run).await?, 6);
    let stale_result = group::commit(pool, &[(&stale_owner_lease, &stale_save)]).await?;
    assert!(stale_result.saved.is_empty());
    assert_eq!(stale_result.refresh, vec![owner_run]);
    assert_eq!(count(pool, "record", owner_run).await?, 0);
    assert_eq!(count(pool, "step", owner_run).await?, 0);
    assert_eq!(count(pool, "inbox", owner_run).await?, 1);
    let refreshed = view(pool, &shard_lease, owner_run).await?;
    let affordable_reserve = budget::remaining(pool, project)
        .await?
        .ok_or_else(|| sqlx::Error::Protocol("missing budget".into()))?;
    assert_eq!(affordable_reserve, 5);
    let affordable = save_for(
        message(pool, &shard_lease, owner_run).await?,
        affordable_reserve,
    );
    let committed = group::commit(pool, &[(&refreshed, &affordable)]).await?;
    assert_eq!(committed.saved, vec![owner_run]);
    assert_eq!(count(pool, "record", owner_run).await?, 1);
    assert_eq!(count(pool, "step", owner_run).await?, 1);
    assert_eq!(count(pool, "inbox", owner_run).await?, 1);
    let reserved_after =
        sqlx::query_scalar::<_, i64>("SELECT reserved FROM flow.budget WHERE project_id = $1")
            .bind(project)
            .fetch_one(pool)
            .await?;
    assert_eq!(reserved_after, 10);
    Ok(())
}

#[tokio::test]
#[ignore]
async fn lost_ack_second_submission_does_not_reserve_again() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    sqlx::query(
        "INSERT INTO flow.budget (project_id, ceiling, reserved) VALUES ('ack-budget', 5, 0) ON CONFLICT (project_id) DO UPDATE SET ceiling = EXCLUDED.ceiling",
    )
    .execute(pool)
    .await?;
    let run_id = start(pool, "ack-budget", "ack").await?;
    let shard_lease = owner(pool, "ack-budget").await?;
    let lease = view(pool, &shard_lease, run_id).await?;
    let message_id = message(pool, &shard_lease, run_id).await?;
    let save_value = save_for(message_id, 5);
    assert!(turn::save(pool, &lease, &save_value).await?);
    assert!(!turn::save(pool, &lease, &save_value).await?);
    assert_eq!(count(pool, "record", run_id).await?, 1);
    let reserved = sqlx::query_scalar::<_, i64>(
        "SELECT reserved FROM flow.budget WHERE project_id = 'ack-budget'",
    )
    .fetch_one(pool)
    .await?;
    assert_eq!(reserved, 5);
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn refused_reservation_waits_then_dispatches_once_after_ceiling_raise() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    sqlx::query(
        "INSERT INTO flow.budget (project_id, ceiling, reserved) VALUES ('wait-budget', 0, 0) ON CONFLICT (project_id) DO UPDATE SET ceiling = EXCLUDED.ceiling",
    )
    .execute(pool)
    .await?;
    let run_id = start(pool, "wait-budget", "wait").await?;
    let shard_lease = owner(pool, "wait-budget").await?;
    let lease = view(pool, &shard_lease, run_id).await?;
    let message_id = message(pool, &shard_lease, run_id).await?;
    let save_value = save_for(message_id, 5);
    assert!(turn::save(pool, &lease, &save_value).await.is_err());
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT status FROM flow.run WHERE run_id = $1")
            .bind(run_id)
            .fetch_one(pool)
            .await?,
        "waiting-budget"
    );
    assert_eq!(count(pool, "record", run_id).await?, 0);
    assert_eq!(count(pool, "step", run_id).await?, 0);
    sqlx::query("UPDATE flow.budget SET ceiling = 5 WHERE project_id = 'wait-budget'")
        .execute(pool)
        .await?;
    let refreshed = view(pool, &shard_lease, run_id).await?;
    assert!(turn::save(pool, &refreshed, &save_value).await?);
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT status FROM flow.run WHERE run_id = $1")
            .bind(run_id)
            .fetch_one(pool)
            .await?,
        "running"
    );
    assert_eq!(count(pool, "record", run_id).await?, 1);
    assert_eq!(count(pool, "step", run_id).await?, 1);
    assert_eq!(count(pool, "inbox", run_id).await?, 1);
    assert!(!turn::save(pool, &refreshed, &save_value).await?);
    assert_eq!(count(pool, "step", run_id).await?, 1);
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn refused_reservation_moves_run_to_waiting_budget_with_constraint_in_force()
-> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    sqlx::query(
        "INSERT INTO flow.budget (project_id, ceiling, reserved) VALUES ('wait-constraint', 0, 0) ON CONFLICT (project_id) DO UPDATE SET ceiling = EXCLUDED.ceiling",
    )
    .execute(pool)
    .await?;
    let run_id = start(pool, "wait-constraint", "wait").await?;
    let shard_lease = owner(pool, "wait-constraint").await?;
    let lease = view(pool, &shard_lease, run_id).await?;
    let message_id = message(pool, &shard_lease, run_id).await?;
    assert!(turn::save(pool, &lease, &save_for(message_id, 5)).await.is_err());
    let status: String = sqlx::query_scalar("SELECT status FROM flow.run WHERE run_id = $1")
        .bind(run_id)
        .fetch_one(pool)
        .await?;
    assert_eq!(status, "waiting-budget");
    let finished_at: Option<chrono::DateTime<chrono::Utc>> =
        sqlx::query_scalar("SELECT finished_at FROM flow.run WHERE run_id = $1")
            .bind(run_id)
            .fetch_one(pool)
            .await?;
    assert_eq!(finished_at, None);
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn ceiling_raise_resumes_waiting_budget_without_manual_save() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    sqlx::query(
        "INSERT INTO flow.budget (project_id, ceiling, reserved) VALUES ('wait-requeue', 0, 0) ON CONFLICT (project_id) DO UPDATE SET ceiling = EXCLUDED.ceiling",
    )
    .execute(pool)
    .await?;
    let run_id = start(pool, "wait-requeue", "wait").await?;
    let shard_lease = owner(pool, "wait-requeue").await?;
    let lease = view(pool, &shard_lease, run_id).await?;
    let message_id = message(pool, &shard_lease, run_id).await?;
    assert!(turn::save(pool, &lease, &save_for(message_id, 5)).await.is_err());
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT status FROM flow.run WHERE run_id = $1")
            .bind(run_id)
            .fetch_one(pool)
            .await?,
        "waiting-budget"
    );
    sqlx::query("UPDATE flow.budget SET ceiling = 5 WHERE project_id = 'wait-requeue'")
        .execute(pool)
        .await?;
    assert_eq!(budget::requeue_waiting_budget(pool).await?, 1);
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT status FROM flow.run WHERE run_id = $1")
            .bind(run_id)
            .fetch_one(pool)
            .await?,
        "running"
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn stale_lease_cannot_flip_waiting_budget_status() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    sqlx::query(
        "INSERT INTO flow.budget (project_id, ceiling, reserved) VALUES ('wait-stale', 0, 0) ON CONFLICT (project_id) DO UPDATE SET ceiling = EXCLUDED.ceiling",
    )
    .execute(pool)
    .await?;
    let run_id = start(pool, "wait-stale", "wait").await?;
    let shard_lease = owner(pool, "wait-stale").await?;
    let lease = view(pool, &shard_lease, run_id).await?;
    let message_id = message(pool, &shard_lease, run_id).await?;
    assert!(turn::save(pool, &lease, &save_for(message_id, 5)).await.is_err());
    let mut tx = pool.begin().await?;
    budget::restore_running_fenced(&mut tx, &[run_id], &[99], &[42]).await?;
    tx.commit().await?;
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT status FROM flow.run WHERE run_id = $1")
            .bind(run_id)
            .fetch_one(pool)
            .await?,
        "waiting-budget"
    );
    Ok(())
}
#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn waiting_run_stays_waiting_while_ceiling_unchanged() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    sqlx::query(
        "INSERT INTO flow.budget (project_id, ceiling, reserved) VALUES ('wait-stay', 0, 0) ON CONFLICT (project_id) DO UPDATE SET ceiling = EXCLUDED.ceiling",
    )
    .execute(pool)
    .await?;
    let run_id = start(pool, "wait-stay", "wait").await?;
    let shard_lease = owner(pool, "wait-stay").await?;
    let lease = view(pool, &shard_lease, run_id).await?;
    let message_id = message(pool, &shard_lease, run_id).await?;
    assert!(turn::save(pool, &lease, &save_for(message_id, 5)).await.is_err());
    assert_eq!(budget::requeue_waiting_budget(pool).await?, 0);
    sqlx::query("UPDATE flow.budget SET ceiling = 4 WHERE project_id = 'wait-stay'")
        .execute(pool)
        .await?;
    assert_eq!(budget::requeue_waiting_budget(pool).await?, 0);
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT status FROM flow.run WHERE run_id = $1")
            .bind(run_id)
            .fetch_one(pool)
            .await?,
        "waiting-budget"
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn two_waiting_runs_at_different_executions_requeue_together() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    sqlx::query(
        "INSERT INTO flow.budget (project_id, ceiling, reserved) VALUES ('wait-two', 0, 0) ON CONFLICT (project_id) DO UPDATE SET ceiling = EXCLUDED.ceiling",
    )
    .execute(pool)
    .await?;
    let first = start(pool, "wait-two", "first").await?;
    let second = start(pool, "wait-two", "second").await?;
    let shard_lease = owner(pool, "wait-two").await?;
    let lease = view(pool, &shard_lease, first).await?;
    let message_id = message(pool, &shard_lease, first).await?;
    assert!(turn::save(pool, &lease, &save_for(message_id, 5)).await.is_err());
    let lease = view(pool, &shard_lease, second).await?;
    let message_id = message(pool, &shard_lease, second).await?;
    assert!(turn::save(pool, &lease, &save_for(message_id, 5)).await.is_err());
    sqlx::query("UPDATE flow.run SET execution = 1 WHERE run_id = $1")
        .bind(first)
        .execute(pool)
        .await?;
    sqlx::query("UPDATE flow.budget SET ceiling = 9 WHERE project_id = 'wait-two'")
        .execute(pool)
        .await?;
    assert_eq!(budget::requeue_waiting_budget(pool).await?, 1);
    sqlx::query("UPDATE flow.budget SET ceiling = 10 WHERE project_id = 'wait-two'")
        .execute(pool)
        .await?;
    sqlx::query("UPDATE flow.run SET status = 'waiting-budget', budget_needed_microusd = 5 WHERE project_id = 'wait-two'")
        .execute(pool)
        .await?;
    assert_eq!(budget::requeue_waiting_budget(pool).await?, 2);
    for run_id in [first, second] {
        assert_eq!(
            sqlx::query_scalar::<_, String>("SELECT status FROM flow.run WHERE run_id = $1")
                .bind(run_id)
                .fetch_one(pool)
                .await?,
            "running"
        );
    }
    Ok(())
}
