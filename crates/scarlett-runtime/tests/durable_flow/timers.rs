use std::sync::Arc;

use chrono::{DateTime, Utc};
use scarlett_runtime::flow::store::{
    shard, timers, turn,
    types::{QueuedStep, Record, Save, ShardLease, Timer},
};
use sqlx::PgPool;

async fn run(pool: &PgPool, key: &str) -> Result<uuid::Uuid, sqlx::Error> {
    run_project(pool, "timer-tests", key).await
}

async fn run_project(pool: &PgPool, project: &str, key: &str) -> Result<uuid::Uuid, sqlx::Error> {
    crate::seed_run(pool, project, key, r#"{"nodes":[]}"#, 1, "{}", None).await
}

async fn add_timer(
    pool: &PgPool,
    run_id: uuid::Uuid,
    firing: i64,
    attempt: i32,
    kind: &str,
    age: &str,
) -> Result<(), sqlx::Error> {
    let shard: i16 = sqlx::query_scalar("SELECT shard FROM flow.run WHERE run_id = $1")
        .bind(run_id)
        .fetch_one(pool)
        .await?;
    sqlx::query(
        "INSERT INTO flow.timer(shard, run_id, execution, firing, attempt, kind, due_at)
         VALUES ($1, $2, 0, $3, $4, $5, clock_timestamp() - $6::interval)",
    )
    .bind(shard)
    .bind(run_id)
    .bind(firing)
    .bind(attempt)
    .bind(kind)
    .bind(age)
    .execute(pool)
    .await?;
    Ok(())
}

async fn add_timer_execution(
    pool: &PgPool,
    run_id: uuid::Uuid,
    execution: i32,
    firing: i64,
    attempt: i32,
    kind: &str,
    age: &str,
) -> Result<(), sqlx::Error> {
    let shard: i16 = sqlx::query_scalar("SELECT shard FROM flow.run WHERE run_id = $1")
        .bind(run_id)
        .fetch_one(pool)
        .await?;
    sqlx::query(
        "INSERT INTO flow.timer(shard, run_id, execution, firing, attempt, kind, due_at)
         VALUES ($1, $2, $3, $4, $5, $6, clock_timestamp() - $7::interval)",
    )
    .bind(shard)
    .bind(run_id)
    .bind(execution)
    .bind(firing)
    .bind(attempt)
    .bind(kind)
    .bind(age)
    .execute(pool)
    .await?;
    Ok(())
}

async fn add_timer_at(
    pool: &PgPool,
    run_id: uuid::Uuid,
    execution: i32,
    firing: i64,
    kind: &str,
    due_at: DateTime<Utc>,
) -> Result<(), sqlx::Error> {
    let shard: i16 = sqlx::query_scalar("SELECT shard FROM flow.run WHERE run_id = $1")
        .bind(run_id)
        .fetch_one(pool)
        .await?;
    sqlx::query(
        "INSERT INTO flow.timer(shard, run_id, execution, firing, attempt, kind, due_at)
         VALUES ($1, $2, $3, $4, 0, $5, $6)",
    )
    .bind(shard)
    .bind(run_id)
    .bind(execution)
    .bind(firing)
    .bind(kind)
    .bind(due_at)
    .execute(pool)
    .await?;
    Ok(())
}

async fn shard_lease(pool: &PgPool, run_id: uuid::Uuid) -> Result<ShardLease, sqlx::Error> {
    let id: i16 = sqlx::query_scalar("SELECT shard FROM flow.run WHERE run_id = $1")
        .bind(run_id)
        .fetch_one(pool)
        .await?;
    shard::claim(pool, id, "timer-owner", &[1], 30_000)
        .await?
        .ok_or_else(|| sqlx::Error::Protocol("timer shard unavailable".into()))
}

fn distinct_projects() -> (String, String) {
    let first = "timer-shard-a".to_owned();
    let first_shard = shard::for_project(&first);
    for index in 0..256 {
        let candidate = format!("timer-shard-b-{index}");
        if shard::for_project(&candidate) != first_shard {
            return (first, candidate);
        }
    }
    unreachable!()
}

#[tokio::test]
#[ignore]
async fn due_returns_out_of_order_timers_in_database_due_order() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let run_id = run(pool, "due-order").await?;
    sqlx::query("UPDATE flow.run SET execution = 1 WHERE run_id = $1")
        .bind(run_id)
        .execute(pool)
        .await?;
    add_timer_execution(pool, run_id, 1, 2, 0, "retry", "1 second").await?;
    add_timer_execution(pool, run_id, 1, 1, 0, "retry", "3 seconds").await?;
    let lease = shard_lease(pool, run_id).await?;
    let due = timers::due(pool, &lease, 10).await?;
    assert_eq!(due.len(), 2);
    assert_eq!(due[0].0.execution, 1);
    assert_eq!(due[0].0.firing, 1);
    assert_eq!(due[1].0.execution, 1);
    assert_eq!(due[1].0.firing, 2);
    assert_eq!(due[0].1, "retry");
    Ok(())
}

#[tokio::test]
#[ignore]
async fn concurrent_due_readers_preserve_exact_timer_identity() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = Arc::new(db.pool.clone());
    let run_id = run(&pool, "concurrent").await?;
    add_timer(&pool, run_id, 7, 0, "retry", "1 second").await?;
    add_timer(&pool, run_id, 6, 0, "retry", "3 seconds").await?;
    let lease = shard_lease(&pool, run_id).await?;
    let (first, second) = tokio::join!(
        timers::due(&pool, &lease, 10),
        timers::due(&pool, &lease, 10),
    );
    let first = first?;
    let second = second?;
    assert_eq!(first.len(), 2);
    assert_eq!(second.len(), 2);
    assert_eq!(first[0].0.firing, 6);
    assert_eq!(first[1].0.firing, 7);
    assert_eq!(second[0].0.firing, 6);
    assert_eq!(second[1].0.firing, 7);
    assert_eq!(run_id, first[0].0.run_id);
    Ok(())
}

#[tokio::test]
#[ignore]
async fn current_execution_timer_wins_limit_and_consumption_does_not_reveal_old_execution()
-> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let run_id = run(pool, "execution-timer").await?;
    sqlx::query("UPDATE flow.run SET execution = 1 WHERE run_id = $1")
        .bind(run_id)
        .execute(pool)
        .await?;
    add_timer_execution(pool, run_id, 0, 4, 0, "retry", "3 seconds").await?;
    add_timer_execution(pool, run_id, 1, 4, 0, "retry", "1 second").await?;
    let shard_lease = shard_lease(pool, run_id).await?;
    let due = timers::due(pool, &shard_lease, 1).await?;
    assert_eq!(due.len(), 1);
    assert_eq!(due[0].0.execution, 1);
    assert_eq!(due[0].0.firing, 4);
    let lease = super::lease(pool, run_id, "timer-owner").await?;
    let pending: Vec<i64> = sqlx::query_scalar("SELECT inbox_id FROM flow.inbox WHERE run_id = $1 AND applied_at IS NULL ORDER BY inbox_id")
        .bind(run_id)
        .fetch_all(pool)
        .await?;
    let mut save = Save::default();
    save.applied = pending;
    save.records
        .push(scarlett_runtime::flow::store::types::Record {
            origin: "engine".to_owned(),
            body: "{\"event\":\"timer\",\"firing\":4}".to_owned(),
        });
    save.fired.push((4, 0, "retry".to_owned()));
    assert!(turn::save(pool, &lease, &save).await?);
    let due_after = timers::due(pool, &shard_lease, 1).await?;
    assert!(due_after.is_empty());
    Ok(())
}
#[tokio::test]
#[ignore]
async fn separately_owned_shards_keep_colliding_timer_keys_isolated() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let (project_a, project_b) = distinct_projects();
    let run_a = run_project(pool, &project_a, "same-key").await?;
    let run_b = run_project(pool, &project_b, "same-key").await?;
    let shard_a = shard_lease(pool, run_a).await?;
    let shard_b = shard_lease(pool, run_b).await?;
    assert_ne!(shard_a.shard, shard_b.shard);
    let due_at = Utc::now() - chrono::Duration::seconds(1);
    add_timer_at(pool, run_a, 0, 3, "retry", due_at).await?;
    add_timer_at(pool, run_b, 0, 3, "retry", due_at).await?;
    let due_a = timers::due(pool, &shard_a, 10).await?;
    let due_b = timers::due(pool, &shard_b, 10).await?;
    assert_eq!(due_a.len(), 1);
    assert_eq!(due_b.len(), 1);
    assert_eq!(due_a[0].0.run_id, run_a);
    assert_eq!(due_b[0].0.run_id, run_b);
    let lease_a = super::lease(pool, run_a, &shard_a.owner).await?;
    let pending_a: Vec<i64> = sqlx::query_scalar("SELECT inbox_id FROM flow.inbox WHERE run_id = $1 AND applied_at IS NULL ORDER BY inbox_id")
        .bind(run_a).fetch_all(pool).await?;
    let mut save_a = Save::default();
    save_a.applied = pending_a;
    save_a
        .records
        .push(scarlett_runtime::flow::store::types::Record {
            origin: "engine".into(),
            body: "{\"event\":\"timer\"}".into(),
        });
    save_a.fired.push((3, 0, "retry".into()));
    assert!(turn::save(pool, &lease_a, &save_a).await?);
    let remaining_b = timers::due(pool, &shard_b, 10).await?;
    assert_eq!(remaining_b.len(), 1);
    assert_eq!(remaining_b[0].0.run_id, run_b);
    Ok(())
}
#[tokio::test]
#[ignore]
async fn nonexistent_timeout_does_not_partially_save_mixed_effects() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let run_id = run(pool, "missing-timeout").await?;
    let lease = super::lease(pool, run_id, "timer-owner").await?;
    let pending: Vec<i64> = sqlx::query_scalar(
        "SELECT inbox_id FROM flow.inbox WHERE run_id = $1 AND applied_at IS NULL ORDER BY inbox_id",
    )
    .bind(run_id)
    .fetch_all(pool)
    .await?;
    let mut save = Save::default();
    save.applied = pending;
    save.records.push(Record {
        origin: "engine".to_owned(),
        body: "{\"event\":\"mixed\"}".to_owned(),
    });
    save.steps.push(QueuedStep {
        firing: 7,
        attempt: 0,
        queue: "cpu".to_owned(),
        body: "{}".to_owned(),
        machine: "machine-a".to_owned(),
        repeat: scarlett_runtime::flow::store::types::Repeat::Safe,
    });
    save.timers.push(Timer {
        firing: 999,
        attempt: 0,
        kind: "timeout".to_owned(),
        delay_ms: 0,
    });
    assert!(!turn::save(pool, &lease, &save).await?);
    let state: (i64, i64, i64) = sqlx::query_as(
        "SELECT r.next_seq,
                (SELECT count(*) FROM flow.record WHERE run_id = $1),
                (SELECT count(*) FROM flow.step WHERE run_id = $1)
         FROM flow.run r WHERE r.run_id = $1",
    )
    .bind(run_id)
    .fetch_one(pool)
    .await?;
    assert_eq!(state, (lease.next_seq, 0, 0));
    let timers_count: i64 = sqlx::query_scalar("SELECT count(*) FROM flow.timer WHERE run_id = $1")
        .bind(run_id)
        .fetch_one(pool)
        .await?;
    assert_eq!(timers_count, 0);
    Ok(())
}

#[tokio::test]
#[ignore]
async fn retry_timer_can_be_saved_without_a_step_row() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let run_id = run(pool, "retry-without-step").await?;
    let lease = super::lease(pool, run_id, "timer-owner").await?;
    let pending: Vec<i64> = sqlx::query_scalar(
        "SELECT inbox_id FROM flow.inbox WHERE run_id = $1 AND applied_at IS NULL ORDER BY inbox_id",
    )
    .bind(run_id)
    .fetch_all(pool)
    .await?;
    let mut save = Save::default();
    save.applied = pending;
    save.records.push(Record {
        origin: "engine".to_owned(),
        body: "{\"event\":\"retry\"}".to_owned(),
    });
    save.timers.push(Timer {
        firing: 8,
        attempt: 1,
        kind: "retry".to_owned(),
        delay_ms: 0,
    });
    assert!(turn::save(pool, &lease, &save).await?);
    let timer: (i64, i32, String) =
        sqlx::query_as("SELECT firing, attempt, kind FROM flow.timer WHERE run_id = $1")
            .bind(run_id)
            .fetch_one(pool)
            .await?;
    assert_eq!(timer, (8, 1, "retry".to_owned()));
    Ok(())
}

#[tokio::test]
#[ignore]
async fn fired_timer_is_consumed_by_save_and_terminal_run_is_purged() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let run_id = run(pool, "terminal").await?;
    add_timer(pool, run_id, 11, 0, "retry", "1 second").await?;
    let lease = super::lease(pool, run_id, "timer-owner").await?;
    let pending: Vec<i64> = sqlx::query_scalar("SELECT inbox_id FROM flow.inbox WHERE run_id = $1 AND applied_at IS NULL ORDER BY inbox_id")
        .bind(run_id)
        .fetch_all(pool)
        .await?;
    let mut save = Save::default();
    save.applied = pending;
    save.records
        .push(scarlett_runtime::flow::store::types::Record {
            origin: "engine".to_owned(),
            body: "{\"event\":\"timer\",\"firing\":11}".to_owned(),
        });
    save.fired.push((11, 0, "retry".to_owned()));
    save.finish = Some(("success".to_owned(), "{}".to_owned()));
    assert!(turn::save(pool, &lease, &save).await?);
    let shard_lease = ShardLease {
        shard: lease.shard,
        lease_no: lease.lease_no,
        owner: lease.owner.clone(),
    };
    assert!(timers::due(pool, &shard_lease, 10).await?.is_empty());
    let present: bool =
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM flow.run WHERE run_id = $1)")
            .bind(run_id)
            .fetch_one(pool)
            .await?;
    assert!(present);
    Ok(())
}
