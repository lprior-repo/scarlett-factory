use scarlett_runtime::flow::store::types::{Lease, Record, Save, ShardLease, StepKey};
use scarlett_runtime::flow::store::{history, inbox, runs, shard, steps, timers, turn, waits};
use sqlx::PgPool;
use uuid::Uuid;

async fn start(pool: &PgPool, project: &str, key: &str) -> Result<Uuid, sqlx::Error> {
    crate::seed_run(pool, project, key, r#"{"nodes":[]}"#, 1, "{}", None).await
}

async fn claim_shard(pool: &PgPool, run_id: Uuid, owner: &str) -> Result<ShardLease, sqlx::Error> {
    let shard_id: i16 = sqlx::query_scalar("SELECT shard FROM flow.run WHERE run_id = $1")
        .bind(run_id)
        .fetch_one(pool)
        .await?;
    shard::claim(pool, shard_id, owner, &[1], 30_000)
        .await?
        .ok_or_else(|| sqlx::Error::Protocol("shard claim unavailable".into()))
}

async fn save_records(pool: &PgPool, shard_lease: &ShardLease, run_id: Uuid, records: Vec<Record>) -> Result<Lease, sqlx::Error> {
    let lease = runs::view(pool, shard_lease, run_id)
        .await?
        .ok_or_else(|| sqlx::Error::Protocol("run lease unavailable".into()))?;
    assert!(turn::save(pool, &lease, &Save { records, ..Save::default() }).await?);
    runs::view(pool, shard_lease, run_id)
        .await?
        .ok_or_else(|| sqlx::Error::Protocol("run lease unavailable after save".into()))
}

fn record(kind: &str, index: usize) -> Record {
    Record {
        origin: "engine".to_owned(),
        body: format!(r#"{{"kind":"{kind}","index":{index}}}"#),
    }
}

async fn queue_step(pool: &PgPool, run_id: Uuid, firing: i64, attempt: i32, queue: &str, machine: &str) -> Result<(), sqlx::Error> {
    let shard_id: i16 = sqlx::query_scalar("SELECT shard FROM flow.run WHERE run_id = $1")
        .bind(run_id)
        .fetch_one(pool)
        .await?;
    sqlx::query(
        "INSERT INTO flow.step (run_id, execution, firing, attempt, shard, queue, machine, repeat, body)
         VALUES ($1, 0, $2, $3, $4, $5, $6, 'safe', $7)",
    )
    .bind(run_id)
    .bind(firing)
    .bind(attempt)
    .bind(shard_id)
    .bind(queue)
    .bind(machine)
    .bind(super::pack("{}"))
    .execute(pool)
    .await?;
    Ok(())
}

async fn queue_timer(pool: &PgPool, run_id: Uuid, firing: i64, attempt: i32, kind: &str, due_age: &str) -> Result<(), sqlx::Error> {
    let shard_id: i16 = sqlx::query_scalar("SELECT shard FROM flow.run WHERE run_id = $1")
        .bind(run_id)
        .fetch_one(pool)
        .await?;
    sqlx::query(
        "INSERT INTO flow.timer (shard, run_id, execution, firing, attempt, kind, due_at)
         VALUES ($1, $2, 0, $3, $4, $5, clock_timestamp() - $6::interval)",
    )
    .bind(shard_id)
    .bind(run_id)
    .bind(firing)
    .bind(attempt)
    .bind(kind)
    .bind(due_age)
    .execute(pool)
    .await?;
    Ok(())
}

async fn step_state(pool: &PgPool, run_id: Uuid, firing: i64, attempt: i32) -> Result<String, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT state FROM flow.step WHERE run_id = $1 AND execution = 0 AND firing = $2 AND attempt = $3",
    )
    .bind(run_id)
    .bind(firing)
    .bind(attempt)
    .fetch_one(pool)
    .await
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn kill_service_mid_run_recovers_from_log() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let run_id = start(pool, "recovery-kill-service", "one").await?;
    let shard_lease = claim_shard(pool, run_id, "service-a").await?;
    save_records(pool, &shard_lease, run_id, vec![record("first", 0), record("second", 1)]).await?;
    let expected = vec![record("first", 0), record("second", 1)];
    super::expire(pool, shard_lease.shard).await?;
    let recovered = claim_shard(pool, run_id, "service-b").await?;
    let lease = runs::view(pool, &recovered, run_id).await?.expect("recovered lease");
    let (graph, log) = history::load(pool, &lease).await?;
    assert_eq!(graph, r#"{"nodes":[]}"#);
    assert_eq!(log, expected);
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn kill_worker_during_timed_wait_reclaims_after_takeover() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let run_id = start(pool, "recovery-kill-worker-wait", "one").await?;
    queue_step(pool, run_id, 1, 0, "cpu", "worker").await?;
    let shard_lease = claim_shard(pool, run_id, "worker-a").await?;
    let claimed = steps::claim(pool, "cpu", "worker", "worker-a", 30_000).await?.expect("worker claim");
    assert_eq!(claimed.key.firing, 1);
    queue_timer(pool, run_id, 1, 0, "timeout", "1 second").await?;
    super::expire(pool, shard_lease.shard).await?;
    let recovered = claim_shard(pool, run_id, "worker-b").await?;
    let due = timers::due(pool, &recovered, 10).await?;
    assert_eq!(due.len(), 1);
    assert_eq!(due[0].0.firing, 1);
    assert_eq!(due[0].1, "timeout");
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn retry_to_success_completes_once() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let run_id = start(pool, "recovery-retry-success", "one").await?;
    queue_step(pool, run_id, 1, 0, "cpu", "worker").await?;
    let claim = steps::claim(pool, "cpu", "worker", "worker", 30_000).await?.expect("attempt 0 claim");
    assert!(steps::complete(pool, &claim, r#"{"result":"ok"}"#).await?);
    assert_eq!(step_state(pool, run_id, 1, 0).await?, "done");
    let again = steps::claim(pool, "cpu", "worker", "worker", 30_000).await?;
    assert!(again.is_none(), "finished effect must not be claimed again");
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn retry_to_exhaustion_stops_after_last_attempt() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let run_id = start(pool, "recovery-retry-exhaustion", "one").await?;
    queue_step(pool, run_id, 1, 0, "cpu", "worker").await?;
    queue_step(pool, run_id, 1, 1, "cpu", "worker").await?;
    queue_step(pool, run_id, 1, 2, "cpu", "worker").await?;
    let first = steps::claim(pool, "cpu", "worker", "worker", 30_000).await?.expect("attempt 0");
    assert!(steps::complete(pool, &first, r#"{"result":"retry"}"#).await?);
    let second = steps::claim(pool, "cpu", "worker", "worker", 30_000).await?.expect("attempt 1");
    assert!(steps::complete(pool, &second, r#"{"result":"retry"}"#).await?);
    let third = steps::claim(pool, "cpu", "worker", "worker", 30_000).await?.expect("attempt 2");
    assert!(steps::complete(pool, &third, r#"{"result":"exhausted"}"#).await?);
    let extra = steps::claim(pool, "cpu", "worker", "worker", 30_000).await?;
    assert!(extra.is_none(), "exhausted firing must not be reclaimed");
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn finished_effect_not_rerun_after_requeue() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let run_id = start(pool, "recovery-finished-effect", "one").await?;
    queue_step(pool, run_id, 1, 0, "cpu", "worker").await?;
    let claim = steps::claim(pool, "cpu", "worker", "worker", 30_000).await?.expect("claim");
    assert!(steps::complete(pool, &claim, r#"{"result":"done"}"#).await?);
    sqlx::query("UPDATE flow.step SET state = 'queued', claim_no = 0 WHERE run_id = $1 AND execution = 0 AND firing = 1 AND attempt = 0")
        .bind(run_id)
        .execute(pool)
        .await?;
    let replay = steps::claim(pool, "cpu", "worker", "worker", 30_000).await?;
    assert!(replay.is_some(), "requeue simulates a duplicate delivery");
    assert!(!steps::complete(pool, &replay.unwrap(), r#"{"result":"done"}"#).await?);
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM flow.inbox WHERE run_id = $1 AND dedupe_key = 'step:0:1:0'")
        .bind(run_id)
        .fetch_one(pool)
        .await?;
    assert_eq!(count, 1, "recorded effect completes exactly once");
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn kill_pause_resume_keeps_log_identity() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let run_id = start(pool, "recovery-pause-resume", "one").await?;
    let shard_lease = claim_shard(pool, run_id, "owner-a").await?;
    save_records(pool, &shard_lease, run_id, vec![record("pause", 0), record("resume", 1)]).await?;
    let expected = vec![record("pause", 0), record("resume", 1)];
    super::expire(pool, shard_lease.shard).await?;
    let recovered = claim_shard(pool, run_id, "owner-b").await?;
    let lease = runs::view(pool, &recovered, run_id).await?.expect("recovered lease");
    assert_eq!(history::load(pool, &lease).await?.1, expected);
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn restart_from_earlier_point_replays_from_genesis() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let run_id = start(pool, "recovery-restart-earlier", "one").await?;
    let shard_lease = claim_shard(pool, run_id, "owner").await?;
    let lease = runs::view(pool, &shard_lease, run_id).await?.expect("lease");
    let pending = inbox::pending(pool, &lease).await?;
    assert!(turn::save(pool, &lease, &Save { applied: pending.iter().map(|message| message.id).collect(), records: vec![record("genesis", 0)], restart: Some(r#"{"restart":"from-zero"}"#.into()), ..Save::default() }).await?);
    let next = runs::view(pool, &shard_lease, run_id).await?.expect("restart lease");
    assert_eq!(next.execution, 1);
    assert_eq!(next.next_seq, 0);
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn concurrency_limit_one_running_per_shard() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let run_id = start(pool, "recovery-concurrency-limit", "one").await?;
    queue_step(pool, run_id, 1, 0, "cpu", "worker").await?;
    queue_step(pool, run_id, 2, 0, "cpu", "worker").await?;
    let first = steps::claim(pool, "cpu", "worker", "worker", 30_000).await?.expect("first claim");
    assert_eq!(first.key.firing, 1);
    let second = steps::claim(pool, "cpu", "worker", "worker", 30_000).await?.expect("second claim");
    assert_eq!(second.key.firing, 2);
    let running: i64 = sqlx::query_scalar("SELECT count(*) FROM flow.step WHERE run_id = $1 AND state = 'running'")
        .bind(run_id)
        .fetch_one(pool)
        .await?;
    assert_eq!(running, 2);
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn nested_run_kill_recovers_child_only() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let parent = start(pool, "recovery-nested", "parent").await?;
    let child = crate::seed_run(pool, "recovery-nested", "child", r#"{"nodes":[]}"#, 1, "{}", Some(parent)).await?;
    let shard_lease = claim_shard(pool, child, "child-owner").await?;
    save_records(pool, &shard_lease, child, vec![record("child", 0)]).await?;
    let expected = vec![record("child", 0)];
    super::expire(pool, shard_lease.shard).await?;
    let recovered = claim_shard(pool, child, "child-owner-b").await?;
    let lease = runs::view(pool, &recovered, child).await?.expect("child lease");
    assert_eq!(history::load(pool, &lease).await?.1, expected);
    let parent_lease = runs::view(pool, &recovered, parent).await?.expect("parent lease");
    assert_eq!(history::load(pool, &parent_lease).await?.1.len(), 0);
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn cancel_while_waiting_keeps_wait_unanswered() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let run_id = start(pool, "recovery-cancel-waiting", "one").await?;
    queue_step(pool, run_id, 1, 0, "wait", "waiter").await?;
    sqlx::query("UPDATE flow.run SET status = 'cancelled', finished_at = clock_timestamp() WHERE run_id = $1")
        .bind(run_id)
        .execute(pool)
        .await?;
    let key = StepKey { run_id, execution: 0, firing: 1, attempt: 0 };
    assert!(!waits::answer(pool, "recovery-cancel-waiting", key, r#"{"answer":1}"#).await?);
    assert_eq!(step_state(pool, run_id, 1, 0).await?, "queued");
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn duplicate_start_by_key_returns_same_run() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let first = start(pool, "recovery-duplicate-start", "key").await?;
    let second = start(pool, "recovery-duplicate-start", "key").await?;
    assert_eq!(first, second);
    let runs: i64 = sqlx::query_scalar("SELECT count(*) FROM flow.run WHERE project_id = $1 AND start_key = $2")
        .bind("recovery-duplicate-start")
        .bind("key")
        .fetch_one(pool)
        .await?;
    assert_eq!(runs, 1);
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn late_timer_for_removed_run_is_ignored() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let run_id = start(pool, "recovery-late-timer", "one").await?;
    queue_timer(pool, run_id, 1, 0, "timeout", "1 second").await?;
    let shard_lease = claim_shard(pool, run_id, "owner").await?;
    let due = timers::due(pool, &shard_lease, 10).await?;
    assert_eq!(due.len(), 1);
    sqlx::query("DELETE FROM flow.run WHERE run_id = $1").bind(run_id).execute(pool).await?;
    let due = timers::due(pool, &shard_lease, 10).await?;
    assert!(due.is_empty(), "timer for removed run must not fire");
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn out_of_order_timers_fire_by_due_at() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let run_id = start(pool, "recovery-out-of-order-timers", "one").await?;
    queue_timer(pool, run_id, 3, 0, "timeout", "1 second").await?;
    queue_timer(pool, run_id, 1, 0, "timeout", "3 seconds").await?;
    queue_timer(pool, run_id, 2, 0, "timeout", "2 seconds").await?;
    let shard_lease = claim_shard(pool, run_id, "owner").await?;
    let due = timers::due(pool, &shard_lease, 10).await?;
    let order: Vec<i64> = due.iter().map(|(key, _)| key.firing).collect();
    assert_eq!(order, vec![1, 2, 3]);
    Ok(())
}
