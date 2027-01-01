use super::*;

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn the_hold_check_is_an_index_probe_per_candidate() -> Test {
    let db = crate::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    let run = begin(pool, TWO_JUDGES).await?;
    let mut driver = driver(pool, run).await?;
    ticks(&mut driver).await?;
    sqlx::query(
        "WITH made AS (
             INSERT INTO flow.run (run_id, shard, project_id, start_key, graph_digest, engine_version)
             SELECT gen_random_uuid(), shard, project_id, start_key || n, graph_digest, engine_version
             FROM flow.run CROSS JOIN generate_series(1, 5000) AS n WHERE run_id = $1 RETURNING run_id)
         INSERT INTO flow.hold (run_id, reason, since)
         SELECT run_id, 'paused', clock_timestamp() FROM made",
    )
    .bind(run)
    .execute(pool)
    .await?;
    sqlx::raw_sql("ANALYZE flow.run; ANALYZE flow.step; ANALYZE flow.hold")
        .execute(pool)
        .await?;
    let plan: Vec<String> = sqlx::query_scalar(
        "EXPLAIN (ANALYZE, BUFFERS, COSTS OFF, TIMING OFF, SUMMARY OFF)
         SELECT s.run_id,s.execution,s.firing,s.attempt,s.body,s.claim_no,s.repeat
         FROM flow.step s JOIN flow.run r USING (run_id, execution, shard)
         JOIN flow.shard h USING (shard, engine_version)
         WHERE r.status='running' AND s.queue='judge' AND s.queue <> 'wait'
           AND (s.queue <> 'local_lease' OR s.local_lease IS NULL)
           AND s.state='queued' AND s.machine=''
           AND NOT EXISTS (SELECT 1 FROM flow.hold p WHERE p.run_id=s.run_id)
           AND NOT EXISTS (SELECT 1 FROM flow.timer t WHERE t.run_id=s.run_id AND t.execution=s.execution AND t.firing=s.firing AND t.attempt=s.attempt AND t.kind IN ('timeout','cancel_grace') AND t.due_at <= statement_timestamp())
         ORDER BY s.created_at,s.run_id,s.execution,s.firing,s.attempt
         LIMIT 1 FOR UPDATE OF s SKIP LOCKED",
    )
    .fetch_all(pool)
    .await?;
    let plan = plan.join("\n");
    println!("{plan}");
    assert!(plan.contains("hold_pkey"), "{plan}");
    assert!(!plan.contains("Seq Scan on hold"), "{plan}");
    Ok(())
}
