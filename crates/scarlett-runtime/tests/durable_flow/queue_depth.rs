use scarlett_runtime::flow::store::{schema, shard, steps, types::StepKey};

#[tokio::test]
#[ignore]
async fn claim_scans_deep_queue_without_cross_machine_leakage() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    schema::install(&db.pool).await?;
    let project = "queue-depth-project";
    let run_id = crate::seed_run(
        &db.pool,
        project,
        "scaled-queue",
        "{\"nodes\":[]}",
        1,
        "{}",
        None,
    )
    .await?;

    let shard_no: i16 = sqlx::query_scalar("SELECT shard FROM flow.run WHERE run_id = $1")
        .bind(run_id)
        .fetch_one(&db.pool)
        .await?;
    for firing in 0..300_i64 {
        sqlx::query(
            "INSERT INTO flow.step
             (run_id, execution, firing, attempt, shard, queue, machine, repeat, body, state, claimed_by, claim_until)
             VALUES ($1, 0, $2, 0, $3, 'model', 'machine-a', 'safe', $4, 'running', 'old-worker', clock_timestamp() + interval '10 minutes')",
        )
        .bind(run_id)
        .bind(firing)
        .bind(shard_no)
        .bind(super::pack(&format!("{{\"row\":{firing}}}")))
        .execute(&db.pool)
        .await?;
    }

    for firing in 300..600_i64 {
        sqlx::query(
            "INSERT INTO flow.step
             (run_id, execution, firing, attempt, shard, queue, machine, repeat, body)
             VALUES ($1, 0, $2, 0, $3, 'model', 'other-machine', 'safe', $4)",
        )
        .bind(run_id)
        .bind(firing)
        .bind(shard_no)
        .bind(super::pack(&format!("{{\"row\":{firing}}}")))
        .execute(&db.pool)
        .await?;
    }

    for firing in 600..700_i64 {
        sqlx::query(
            "INSERT INTO flow.step
             (run_id, execution, firing, attempt, shard, queue, machine, repeat, body)
             VALUES ($1, 0, $2, 0, $3, 'other-queue', 'machine-a', 'safe', $4)",
        )
        .bind(run_id)
        .bind(firing)
        .bind(shard_no)
        .bind(super::pack(&format!("{{\"row\":{firing}}}")))
        .execute(&db.pool)
        .await?;
    }

    let winner = StepKey {
        run_id,
        execution: 0,
        firing: 700,
        attempt: 0,
    };
    sqlx::query(
        "INSERT INTO flow.step
         (run_id, execution, firing, attempt, shard, queue, machine, repeat, body)
         VALUES ($1, 0, 700, 0, $2, 'model', 'machine-a', 'safe', $3)",
    )
    .bind(run_id)
    .bind(shard_no)
    .bind(super::pack("{\"winner\":true}"))
    .execute(&db.pool)
    .await?;

    let explain = sqlx::query_scalar::<_, String>(
        "EXPLAIN (ANALYZE, BUFFERS, FORMAT TEXT)
         WITH ready AS (
             SELECT r.run_id
             FROM flow.run r
             WHERE r.shard = $1 AND r.status = 'running'
               AND EXISTS (
                 SELECT 1 FROM flow.step s
                 WHERE s.run_id = r.run_id AND s.execution = r.execution
                   AND s.shard = r.shard AND s.queue = 'model'
                   AND s.state = 'queued' AND (s.machine = 'machine-a' OR s.machine = '')
               )
             ORDER BY r.created_at, r.run_id
             FOR UPDATE OF r SKIP LOCKED
         )
         SELECT run_id FROM ready LIMIT 1",
    )
    .bind(shard_no)
    .fetch_all(&db.pool)
    .await?;
    assert!(!explain.is_empty());

    let shard_lease = shard::claim(&db.pool, shard_no, "queue-depth-owner", &[1], 60_000)
        .await?
        .ok_or_else(|| sqlx::Error::Protocol("shard claim missing".into()))?;
    let mut head_tx = db.pool.begin().await?;
    sqlx::query(
        "UPDATE flow.step SET created_at = clock_timestamp() - interval '1 second'
         WHERE run_id = $1 AND execution = 0 AND firing = 700 AND attempt = 0",
    )
    .bind(run_id)
    .execute(&mut *head_tx)
    .await?;
    sqlx::query(
        "SELECT run_id FROM flow.step
         WHERE run_id = $1 AND execution = 0 AND firing = 700 AND attempt = 0
         FOR UPDATE",
    )
    .bind(run_id)
    .fetch_one(&mut *head_tx)
    .await?;
    sqlx::query(
        "INSERT INTO flow.step
         (run_id, execution, firing, attempt, shard, queue, machine, repeat, body)
         VALUES ($1, 0, 701, 0, $2, 'model', 'machine-a', 'safe', $3)",
    )
    .bind(run_id)
    .bind(shard_no)
    .bind(super::pack("{\"pinned\":true}"))
    .execute(&db.pool)
    .await?;
    sqlx::query(
        "INSERT INTO flow.step
         (run_id, execution, firing, attempt, shard, queue, machine, repeat, body)
         VALUES ($1, 0, 702, 0, $2, 'model', '', 'safe', $3)",
    )
    .bind(run_id)
    .bind(shard_no)
    .bind(super::pack("{\"wildcard\":true}"))
    .execute(&db.pool)
    .await?;
    let second = steps::claim(&db.pool, "model", "machine-a", "worker-b", 60_000)
        .await?
        .ok_or_else(|| sqlx::Error::Protocol("same-run pinned step was not claimed".into()))?;
    assert_eq!(second.key.firing, 701);
    head_tx.rollback().await?;
    let claim = steps::claim(&db.pool, "model", "machine-a", "worker-a", 60_000)
        .await?
        .ok_or_else(|| sqlx::Error::Protocol("eligible step was not claimed".into()))?;
    assert_eq!(claim.key, winner);
    assert_eq!(shard_lease.shard, shard_no);

    let winner_state: (String, Option<String>, i64) = sqlx::query_as(
        "SELECT state, claimed_by, claim_no FROM flow.step
         WHERE run_id = $1 AND execution = 0 AND firing = 700 AND attempt = 0",
    )
    .bind(run_id)
    .fetch_one(&db.pool)
    .await?;
    assert_eq!(winner_state.0, "running");
    assert_eq!(winner_state.1.as_deref(), Some("worker-a"));
    assert_eq!(winner_state.2, 1);

    let (running_count, other_machine_queued, other_queue_queued): (i64, i64, i64) = sqlx::query_as(
        "SELECT
            (SELECT count(*) FROM flow.step WHERE run_id = $1 AND state = 'running' AND firing < 300),
            (SELECT count(*) FROM flow.step WHERE run_id = $1 AND queue = 'model' AND machine = 'other-machine' AND state = 'queued'),
            (SELECT count(*) FROM flow.step WHERE run_id = $1 AND queue = 'other-queue' AND state = 'queued')",
    )
    .bind(run_id)
    .fetch_one(&db.pool)
    .await?;
    assert_eq!(running_count, 300);
    assert_eq!(other_machine_queued, 300);
    assert_eq!(other_queue_queued, 100);

    let untouched_claims: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM flow.step
         WHERE run_id = $1 AND firing < 300 AND claim_no = 0
         AND state = 'running'",
    )
    .bind(run_id)
    .fetch_one(&db.pool)
    .await?;
    assert_eq!(untouched_claims, 300);
    Ok(())
}
