use scarlett_runtime::flow::store::{projects, runs, steps, types::StepKey, waits};
use sqlx::{PgPool, Row};
use uuid::Uuid;

async fn run(pool: &PgPool, project: &str, key: &str) -> Result<Uuid, sqlx::Error> {
    runs::start(pool, project, key, r#"{"nodes":[]}"#, 1, "{}", None).await
}

async fn queue_wait(pool: &PgPool, run_id: Uuid, firing: i64) -> Result<StepKey, sqlx::Error> {
    sqlx::query(
        "INSERT INTO flow.step
         (run_id, execution, firing, attempt, shard, queue, machine, repeat, body)
         SELECT run_id, 0, $2, 0, shard, 'wait', 'waiter', 'never', $3
         FROM flow.run WHERE run_id = $1",
    )
    .bind(run_id)
    .bind(firing)
    .bind(super::pack("{}"))
    .execute(pool)
    .await?;
    Ok(StepKey {
        run_id,
        execution: 0,
        firing,
        attempt: 0,
    })
}

#[tokio::test]
#[ignore]
async fn wait_steps_are_not_claimed_by_workers() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let key = queue_wait(&db.pool, run(&db.pool, "wait-worker", "one").await?, 1).await?;
    assert!(
        steps::claim(&db.pool, "wait", "other-machine", "worker", 30_000)
            .await?
            .is_none()
    );
    let state: String = sqlx::query_scalar(
        "SELECT state FROM flow.step
         WHERE run_id = $1 AND execution = $2 AND firing = $3 AND attempt = $4",
    )
    .bind(key.run_id)
    .bind(key.execution)
    .bind(key.firing)
    .bind(key.attempt)
    .fetch_one(&db.pool)
    .await?;
    assert_eq!(state, "queued");
    Ok(())
}

#[tokio::test]
#[ignore]
async fn cancellation_refuses_wait_reply_and_keeps_it_unanswered() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let run_id = run(&db.pool, "wait-cancel", "one").await?;
    let key = queue_wait(&db.pool, run_id, 2).await?;
    sqlx::query(
        "UPDATE flow.run SET status = 'cancelled', finished_at = clock_timestamp()
         WHERE run_id = $1",
    )
    .bind(run_id)
    .execute(&db.pool)
    .await?;
    assert!(!waits::answer(&db.pool, "wait-cancel", key, "{\"answer\":1}").await?);
    let state: String = sqlx::query_scalar(
        "SELECT state FROM flow.step
         WHERE run_id = $1 AND execution = $2 AND firing = $3 AND attempt = $4",
    )
    .bind(key.run_id)
    .bind(key.execution)
    .bind(key.firing)
    .bind(key.attempt)
    .fetch_one(&db.pool)
    .await?;
    assert_eq!(state, "queued");
    Ok(())
}

#[tokio::test]
#[ignore]
async fn wrong_project_cannot_answer_wait() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let run_id = run(&db.pool, "wait-owner", "one").await?;
    let key = queue_wait(&db.pool, run_id, 3).await?;
    assert!(!waits::answer(&db.pool, "other-project", key, "{\"answer\":2}").await?);
    let state: String = sqlx::query_scalar(
        "SELECT state FROM flow.step
         WHERE run_id = $1 AND execution = $2 AND firing = $3 AND attempt = $4",
    )
    .bind(key.run_id)
    .bind(key.execution)
    .bind(key.firing)
    .bind(key.attempt)
    .fetch_one(&db.pool)
    .await?;
    assert_eq!(state, "queued");
    Ok(())
}

#[tokio::test]
#[ignore]
async fn wait_reply_completes_once_without_duplicate_inbox_messages() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let run_id = run(&db.pool, "wait-answer", "one").await?;
    let key = queue_wait(&db.pool, run_id, 4).await?;
    assert!(waits::answer(&db.pool, "wait-answer", key, "{\"answer\":3}").await?);
    assert!(!waits::answer(&db.pool, "wait-answer", key, "{\"answer\":4}").await?);
    assert!(!waits::answer(&db.pool, "wait-answer", key, "{\"answer\":5}").await?);
    let state: String = sqlx::query_scalar(
        "SELECT state FROM flow.step
         WHERE run_id = $1 AND execution = $2 AND firing = $3 AND attempt = $4",
    )
    .bind(key.run_id)
    .bind(key.execution)
    .bind(key.firing)
    .bind(key.attempt)
    .fetch_one(&db.pool)
    .await?;
    assert_eq!(state, "done");
    let rows = sqlx::query(
        "SELECT dedupe_key, body FROM flow.inbox
         WHERE run_id = $1 AND dedupe_key = 'step:0:4:0'",
    )
    .bind(run_id)
    .fetch_all(&db.pool)
    .await?;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].try_get::<String, _>("dedupe_key")?, "step:0:4:0");
    let body: Vec<u8> = rows[0].try_get("body")?;
    assert_eq!(super::unpack(&body), "{\"answer\":3}");
    Ok(())
}

#[tokio::test]
#[ignore]
async fn concurrent_answer_and_cancel_settle_wait_once() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let run_id = run(&db.pool, "wait-race", "one").await?;
    let key = queue_wait(&db.pool, run_id, 5).await?;
    let barrier = std::sync::Arc::new(tokio::sync::Barrier::new(3));
    let answer_pool = db.pool.clone();
    let cancel_pool = db.pool.clone();
    let answer_barrier = barrier.clone();
    let cancel_barrier = barrier.clone();
    let answer = tokio::spawn(async move {
        answer_barrier.wait().await;
        waits::answer(&answer_pool, "wait-race", key, "{\"answer\":6}").await
    });
    let cancel = tokio::spawn(async move {
        cancel_barrier.wait().await;
        projects::send(
            &cancel_pool,
            "wait-race",
            run_id,
            "cancel",
            "{\"cancel\":true}",
        )
        .await
    });
    barrier.wait().await;
    let answer_result = answer
        .await
        .map_err(|error| sqlx::Error::Protocol(error.to_string().into()))??;
    let cancel_result = cancel
        .await
        .map_err(|error| sqlx::Error::Protocol(error.to_string().into()))??;
    assert!(answer_result || cancel_result);
    let state: String = sqlx::query_scalar(
        "SELECT state FROM flow.step
         WHERE run_id = $1 AND execution = $2 AND firing = $3 AND attempt = $4",
    )
    .bind(key.run_id)
    .bind(key.execution)
    .bind(key.firing)
    .bind(key.attempt)
    .fetch_one(&db.pool)
    .await?;
    assert_ne!(state, "running");
    let settled: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM flow.inbox
         WHERE run_id = $1 AND dedupe_key = 'step:0:5:0'",
    )
    .bind(run_id)
    .fetch_one(&db.pool)
    .await?;
    assert!(settled <= 1);
    let unrelated: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM flow.inbox
         WHERE run_id = $1
           AND dedupe_key NOT IN ('start', 'cancel', 'step:0:5:0')",
    )
    .bind(run_id)
    .fetch_one(&db.pool)
    .await?;
    assert_eq!(unrelated, 0);
    Ok(())
}

#[tokio::test]
#[ignore]
async fn prior_execution_wait_is_refused_after_restart() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let run_id = run(&db.pool, "wait-restart", "one").await?;
    let prior = queue_wait(&db.pool, run_id, 6).await?;
    sqlx::query("UPDATE flow.run SET execution = 1 WHERE run_id = $1")
        .bind(run_id)
        .execute(&db.pool)
        .await?;
    let current = StepKey {
        run_id,
        execution: 1,
        firing: 6,
        attempt: 0,
    };
    sqlx::query(
        "INSERT INTO flow.step
         (run_id, execution, firing, attempt, shard, queue, machine, repeat, body)
         SELECT run_id, 1, $2, 0, shard, 'wait', 'waiter', 'never', $3
         FROM flow.run WHERE run_id = $1",
    )
    .bind(run_id)
    .bind(current.firing)
    .bind(super::pack("{}"))
    .execute(&db.pool)
    .await?;
    assert!(!waits::answer(&db.pool, "wait-restart", prior, "{\"old\":true}").await?);
    let prior_inbox: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM flow.inbox
         WHERE run_id = $1 AND dedupe_key = 'step:0:6:0'",
    )
    .bind(run_id)
    .fetch_one(&db.pool)
    .await?;
    assert_eq!(prior_inbox, 0);
    assert!(waits::answer(&db.pool, "wait-restart", current, "{\"new\":true}").await?);
    let current_state: String = sqlx::query_scalar(
        "SELECT state FROM flow.step
         WHERE run_id = $1 AND execution = 1 AND firing = 6 AND attempt = 0",
    )
    .bind(run_id)
    .fetch_one(&db.pool)
    .await?;
    assert_eq!(current_state, "done");
    let current_inbox: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM flow.inbox
         WHERE run_id = $1 AND dedupe_key = 'step:1:6:0'",
    )
    .bind(run_id)
    .fetch_one(&db.pool)
    .await?;
    assert_eq!(current_inbox, 1);
    Ok(())
}

#[tokio::test]
#[ignore]
async fn conflicting_wait_reply_preserves_reserved_payload_and_timeout_scope()
-> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let run_id = run(&db.pool, "wait-conflict", "one").await?;
    let reserved = queue_wait(&db.pool, run_id, 7).await?;
    sqlx::query(
        "INSERT INTO flow.timer (run_id, execution, firing, attempt, shard, kind, due_at)
         SELECT run_id, 0, 7, 0, shard, 'timeout', clock_timestamp() + interval '1 hour'
         FROM flow.run WHERE run_id = $1",
    )
    .bind(run_id)
    .execute(&db.pool)
    .await?;
    sqlx::query(
        "INSERT INTO flow.inbox (shard, run_id, dedupe_key, body)
         SELECT shard, run_id, 'step:0:7:0', $2
         FROM flow.run WHERE run_id = $1",
    )
    .bind(run_id)
    .bind(super::pack("{\"reserved\":true}"))
    .execute(&db.pool)
    .await?;

    assert!(!waits::answer(&db.pool, "wait-conflict", reserved, "{\"answer\":false}").await?);
    let state: String = sqlx::query_scalar(
        "SELECT state FROM flow.step
         WHERE run_id = $1 AND execution = 0 AND firing = 7 AND attempt = 0",
    )
    .bind(run_id)
    .fetch_one(&db.pool)
    .await?;
    assert_eq!(state, "queued");
    let timeout_count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM flow.timer
         WHERE run_id = $1 AND execution = 0 AND firing = 7 AND attempt = 0
           AND kind = 'timeout'",
    )
    .bind(run_id)
    .fetch_one(&db.pool)
    .await?;
    assert_eq!(timeout_count, 1);
    let reserved_body: Vec<u8> = sqlx::query_scalar(
        "SELECT body FROM flow.inbox
         WHERE run_id = $1 AND dedupe_key = 'step:0:7:0'",
    )
    .bind(run_id)
    .fetch_one(&db.pool)
    .await?;
    assert_eq!(super::unpack(&reserved_body), "{\"reserved\":true}");

    let accepted = StepKey {
        run_id,
        execution: 0,
        firing: 8,
        attempt: 0,
    };
    sqlx::query(
        "INSERT INTO flow.step
         (run_id, execution, firing, attempt, shard, queue, machine, repeat, body)
         SELECT run_id, 0, 8, 0, shard, 'wait', 'waiter', 'never', $2
         FROM flow.run WHERE run_id = $1",
    )
    .bind(run_id)
    .bind(super::pack("{}"))
    .execute(&db.pool)
    .await?;
    sqlx::query(
        "INSERT INTO flow.timer (run_id, execution, firing, attempt, shard, kind, due_at)
         SELECT run_id, 0, 8, 0, shard, 'timeout', clock_timestamp() + interval '1 hour'
         FROM flow.run WHERE run_id = $1",
    )
    .bind(run_id)
    .execute(&db.pool)
    .await?;
    assert!(waits::answer(&db.pool, "wait-conflict", accepted, "{\"answer\":true}").await?);
    let accepted_timeout: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM flow.timer
         WHERE run_id = $1 AND execution = 0 AND firing = 8 AND attempt = 0
           AND kind = 'timeout'",
    )
    .bind(run_id)
    .fetch_one(&db.pool)
    .await?;
    assert_eq!(accepted_timeout, 0);
    let reserved_timeout: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM flow.timer
         WHERE run_id = $1 AND execution = 0 AND firing = 7 AND attempt = 0
           AND kind = 'timeout'",
    )
    .bind(run_id)
    .fetch_one(&db.pool)
    .await?;
    assert_eq!(reserved_timeout, 1);
    Ok(())
}
