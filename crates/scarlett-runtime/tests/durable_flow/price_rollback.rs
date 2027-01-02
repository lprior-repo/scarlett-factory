use scarlett_runtime::flow::store::{
    turn,
    types::{Lease, QueuedStep, Record, Repeat, Save, Scope, Timer},
};
use sqlx::{PgPool, Row};
use uuid::Uuid;

async fn setup(pool: &PgPool, project: &str, key: &str) -> Result<(Uuid, Lease, i64), sqlx::Error> {
    let run_id = crate::seed_run(pool, project, key, "{}", 1, "{\"input\":1}", None).await?;
    let lease = super::lease(pool, run_id, "price-owner").await?;
    let message: i64 = sqlx::query_scalar("SELECT inbox_id FROM flow.inbox WHERE run_id = $1 AND applied_at IS NULL ORDER BY inbox_id LIMIT 1")
        .bind(run_id).fetch_optional(pool).await?
        .ok_or_else(|| sqlx::Error::Protocol("missing inbox".into()))?;
    Ok((run_id, lease, message))
}

fn save(message: i64) -> Save {
    Save {
        applied: vec![message],
        records: vec![Record {
            origin: "host".into(),
            body: "{\"reserved\":5}".into(),
        }],
        steps: vec![QueuedStep {
            firing: 1,
            attempt: 0,
            queue: "cpu".into(),
            body: "{}".into(),
            machine: "machine-a".into(),
            repeat: Repeat::Safe,
        }],
        timers: vec![Timer {
            firing: 1,
            attempt: 0,
            kind: "retry".into(),
            delay_ms: 500,
        }],
        scopes: vec![Scope {
            id: 1,
            state: "acquiring".into(),
            sandbox_ref: None,
            queue: "cpu".into(),
            machine: None,
        }],
        reserve: 5,
        snapshot: Some(vec![1, 2, 3]),
        ..Save::default()
    }
}

async fn shard(pool: &PgPool, run_id: Uuid) -> Result<i16, sqlx::Error> {
    sqlx::query_scalar("SELECT shard FROM flow.run WHERE run_id = $1")
        .bind(run_id)
        .fetch_one(pool)
        .await
}

async fn snapshot(pool: &PgPool, run_id: Uuid) -> Result<Vec<String>, sqlx::Error> {
    let queries = [
        "SELECT COALESCE(json_agg(t ORDER BY inbox_id), '[]')::text FROM (SELECT inbox_id, shard, dedupe_key, encode(body, 'hex') AS body, applied_at FROM flow.inbox WHERE run_id = $1) t",
        "SELECT COALESCE(json_agg(t ORDER BY execution, first_seq), '[]')::text FROM (SELECT execution, first_seq, count, encode(body, 'hex') AS body FROM flow.record WHERE run_id = $1) t",
        "SELECT COALESCE(json_agg(t ORDER BY execution, firing, attempt), '[]')::text FROM (SELECT execution, firing, attempt, shard, queue, machine, encode(body, 'hex') AS body, repeat, state, signal, local_lease, claim_no, claimed_by, claim_until FROM flow.step WHERE run_id = $1) t",
        "SELECT COALESCE(json_agg(t ORDER BY execution, firing, attempt, kind), '[]')::text FROM (SELECT execution, firing, attempt, kind, shard, due_at FROM flow.timer WHERE run_id = $1) t",
        "SELECT COALESCE(json_agg(t ORDER BY execution, scope), '[]')::text FROM (SELECT execution, scope, shard, queue, state, sandbox_ref, machine, claim_no, claimed_by, claim_until FROM flow.scope WHERE run_id = $1) t",
        "SELECT COALESCE(json_agg(t ORDER BY execution), '[]')::text FROM (SELECT execution, next_seq, engine_version, encode(state, 'hex') AS state FROM flow.snapshot WHERE run_id = $1) t",
        "SELECT COALESCE(json_agg(t ORDER BY project_id), '[]')::text FROM (SELECT project_id, ceiling, reserved FROM flow.budget WHERE project_id = (SELECT project_id FROM flow.run WHERE run_id = $1)) t",
        "SELECT COALESCE(json_agg(t), '[]')::text FROM (SELECT shard, status, execution, next_seq, encode(result, 'hex') AS result, finished_at FROM flow.run WHERE run_id = $1) t",
    ];
    let mut result = Vec::with_capacity(queries.len());
    for query in queries {
        result.push(
            sqlx::query_scalar::<_, String>(query)
                .bind(run_id)
                .fetch_one(pool)
                .await?,
        );
    }
    Ok(result)
}

async fn seed_existing(pool: &PgPool, run_id: Uuid) -> Result<(), sqlx::Error> {
    let shard = shard(pool, run_id).await?;
    sqlx::query("INSERT INTO flow.record(run_id, execution, first_seq, count, body) VALUES($1, 0, 99, 1, $2)")
        .bind(run_id).bind(super::pack("{\"old\":true}")).execute(pool).await?;
    sqlx::query("INSERT INTO flow.step(run_id, execution, firing, attempt, shard, queue, machine, repeat, body) VALUES($1, 0, 99, 0, $2, 'old', 'old-machine', 'safe', $3)")
        .bind(run_id).bind(shard).bind(super::pack("{}")).execute(pool).await?;
    sqlx::query("INSERT INTO flow.timer(run_id, execution, firing, attempt, kind, shard, due_at) VALUES($1, 0, 99, 0, 'retry', $2, clock_timestamp() + interval '1 hour')")
        .bind(run_id).bind(shard).execute(pool).await?;
    sqlx::query("INSERT INTO flow.scope(run_id, execution, scope, shard, queue, state, sandbox_ref, machine) VALUES($1, 0, 99, $2, 'old', 'held', 'old-sandbox', 'old-machine')")
        .bind(run_id).bind(shard).execute(pool).await?;
    sqlx::query("INSERT INTO flow.snapshot(run_id, execution, next_seq, engine_version, state, log_bytes, checksum) VALUES($1, 0, 0, 1, $2, 0, decode(repeat('03', 32), 'hex'))")
        .bind(run_id).bind(vec![1_u8, 2]).execute(pool).await?;
    Ok(())
}

#[tokio::test]
#[ignore]
async fn rejected_last_write_budget_leaves_everything_unchanged() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    sqlx::query(
        "INSERT INTO flow.budget(project_id, ceiling, reserved) VALUES('rollback-budget', 0, 0) ON CONFLICT (project_id) DO UPDATE SET ceiling = EXCLUDED.ceiling",
    )
    .execute(pool)
    .await?;
    let (run_id, lease, message) = setup(pool, "rollback-budget", "rollback").await?;
    seed_existing(pool, run_id).await?;
    let mut expected = snapshot(pool, run_id).await?;
    for rows in &mut expected {
        *rows = rows.replace(r#""status":"running""#, r#""status":"waiting-budget""#);
    }
    let error = turn::save(pool, &lease, &save(message))
        .await
        .expect_err("budget must reject");
    assert!(error.to_string().contains("budget_conflict"));
    assert_eq!(snapshot(pool, run_id).await?, expected);
    Ok(())
}

#[tokio::test]
#[ignore]
async fn rejected_reservation_can_retry_after_balance_change_without_duplicates()
-> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    sqlx::query(
        "INSERT INTO flow.budget(project_id, ceiling, reserved) VALUES('retry-price-budget', 0, 0) ON CONFLICT (project_id) DO UPDATE SET ceiling = EXCLUDED.ceiling",
    )
    .execute(pool)
    .await?;
    let (run_id, lease, message) = setup(pool, "retry-price-budget", "retry").await?;
    let save = save(message);
    assert!(turn::save(pool, &lease, &save).await.is_err());
    sqlx::query("UPDATE flow.budget SET ceiling = 5 WHERE project_id = 'retry-price-budget'")
        .execute(pool)
        .await?;
    assert!(turn::save(pool, &lease, &save).await?);
    assert!(!turn::save(pool, &lease, &save).await?);
    let counts = sqlx::query("SELECT (SELECT count(*) FROM flow.record WHERE run_id=$1) AS records, (SELECT count(*) FROM flow.step WHERE run_id=$1) AS steps, (SELECT count(*) FROM flow.timer WHERE run_id=$1) AS timers, (SELECT count(*) FROM flow.scope WHERE run_id=$1) AS scopes, (SELECT count(*) FROM flow.snapshot WHERE run_id=$1) AS snapshots, (SELECT count(*) FROM flow.inbox WHERE run_id=$1 AND applied_at IS NOT NULL) AS applied")
        .bind(run_id).fetch_one(pool).await?;
    assert_eq!(counts.try_get::<i64, _>("records")?, 1);
    assert_eq!(counts.try_get::<i64, _>("steps")?, 1);
    assert_eq!(counts.try_get::<i64, _>("timers")?, 1);
    assert_eq!(counts.try_get::<i64, _>("scopes")?, 1);
    assert_eq!(counts.try_get::<i64, _>("snapshots")?, 0);
    assert_eq!(counts.try_get::<i64, _>("applied")?, 1);
    let reserved: i64 = sqlx::query_scalar(
        "SELECT reserved FROM flow.budget WHERE project_id='retry-price-budget'",
    )
    .fetch_one(pool)
    .await?;
    assert_eq!(reserved, 5);
    Ok(())
}

#[tokio::test]
#[ignore]
async fn multi_project_batch_rejection_leaves_funded_neighbor_without_spend_or_timers()
-> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    sqlx::query("INSERT INTO flow.budget(project_id, ceiling, reserved) VALUES('batch-funded', 5, 0), ('batch-unfunded', 0, 0) ON CONFLICT (project_id) DO UPDATE SET ceiling = EXCLUDED.ceiling").execute(pool).await?;
    let (funded_id, funded_lease, funded_message) = setup(pool, "batch-funded", "funded").await?;
    let (unfunded_id, unfunded_lease, unfunded_message) =
        setup(pool, "batch-unfunded", "unfunded").await?;
    let funded_save = save(funded_message);
    let unfunded_save = save(unfunded_message);
    let batch = [
        (&funded_lease, &funded_save),
        (&unfunded_lease, &unfunded_save),
    ];
    let error = turn::save_batch(pool, &batch)
        .await
        .expect_err("unfunded member must reject batch");
    assert!(error.to_string().contains("budget_conflict"));
    for (project, run_id) in [("batch-funded", funded_id), ("batch-unfunded", unfunded_id)] {
        let reserved: i64 =
            sqlx::query_scalar("SELECT reserved FROM flow.budget WHERE project_id = $1")
                .bind(project)
                .fetch_one(pool)
                .await?;
        assert_eq!(reserved, 0);
        let counts = sqlx::query("SELECT (SELECT count(*) FROM flow.record WHERE run_id=$1) AS records, (SELECT count(*) FROM flow.step WHERE run_id=$1) AS steps, (SELECT count(*) FROM flow.timer WHERE run_id=$1) AS timers, (SELECT count(*) FROM flow.scope WHERE run_id=$1) AS scopes, (SELECT count(*) FROM flow.inbox WHERE run_id=$1 AND applied_at IS NOT NULL) AS applied").bind(run_id).fetch_one(pool).await?;
        assert_eq!(counts.try_get::<i64, _>("records")?, 0);
        assert_eq!(counts.try_get::<i64, _>("steps")?, 0);
        assert_eq!(counts.try_get::<i64, _>("timers")?, 0);
        assert_eq!(counts.try_get::<i64, _>("scopes")?, 0);
        assert_eq!(counts.try_get::<i64, _>("applied")?, 0);
    }
    sqlx::query("UPDATE flow.budget SET ceiling = 5 WHERE project_id = 'batch-unfunded'")
        .execute(pool)
        .await?;
    assert!(turn::save_batch(pool, &batch).await?);
    for (project, run_id) in [("batch-funded", funded_id), ("batch-unfunded", unfunded_id)] {
        let reserved: i64 =
            sqlx::query_scalar("SELECT reserved FROM flow.budget WHERE project_id = $1")
                .bind(project)
                .fetch_one(pool)
                .await?;
        assert_eq!(reserved, 5);
        let counts = sqlx::query("SELECT (SELECT count(*) FROM flow.record WHERE run_id=$1) AS records, (SELECT count(*) FROM flow.step WHERE run_id=$1) AS steps, (SELECT count(*) FROM flow.timer WHERE run_id=$1) AS timers, (SELECT count(*) FROM flow.scope WHERE run_id=$1) AS scopes, (SELECT count(*) FROM flow.inbox WHERE run_id=$1 AND applied_at IS NOT NULL) AS applied").bind(run_id).fetch_one(pool).await?;
        assert_eq!(counts.try_get::<i64, _>("records")?, 1);
        assert_eq!(counts.try_get::<i64, _>("steps")?, 1);
        assert_eq!(counts.try_get::<i64, _>("timers")?, 1);
        assert_eq!(counts.try_get::<i64, _>("scopes")?, 1);
        assert_eq!(counts.try_get::<i64, _>("applied")?, 1);
    }
    Ok(())
}

#[tokio::test]
#[ignore]
async fn direct_spend_wins_group_reservation_without_partial_effects_or_double_reserve()
-> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    sqlx::query(
        "INSERT INTO flow.budget(project_id, ceiling, reserved) VALUES('direct-race', 5, 0) ON CONFLICT (project_id) DO UPDATE SET ceiling = EXCLUDED.ceiling",
    )
    .execute(pool)
    .await?;
    let (run_id, lease, message) = setup(pool, "direct-race", "race").await?;
    let save = save(message);
    let barrier = std::sync::Arc::new(tokio::sync::Barrier::new(2));
    let direct_pool = pool.clone();
    let direct_barrier = barrier.clone();
    let direct = async move {
        let mut tx = direct_pool.begin().await?;
        sqlx::query("SELECT reserved FROM flow.budget WHERE project_id = 'direct-race' FOR UPDATE")
            .execute(&mut *tx)
            .await?;
        direct_barrier.wait().await;
        let changed = sqlx::query("UPDATE flow.budget SET reserved = reserved + 5 WHERE project_id = 'direct-race' AND reserved + 5 <= ceiling").execute(&mut *tx).await?.rows_affected();
        tx.commit().await?;
        Ok::<u64, sqlx::Error>(changed)
    };
    let flow_pool = pool.clone();
    let flow_barrier = barrier.clone();
    let flow = async {
        flow_barrier.wait().await;
        turn::save_batch(&flow_pool, &[(&lease, &save)]).await
    };
    let (direct_result, flow_result) = tokio::join!(direct, flow);
    assert_eq!(direct_result?, 1);
    let error = flow_result.expect_err("flow reservation must lose the held ledger race");
    assert!(error.to_string().contains("budget_conflict"));
    let reserved: i64 =
        sqlx::query_scalar("SELECT reserved FROM flow.budget WHERE project_id = 'direct-race'")
            .fetch_one(pool)
            .await?;
    assert_eq!(reserved, 5);
    let counts = sqlx::query("SELECT (SELECT count(*) FROM flow.record WHERE run_id=$1) AS records, (SELECT count(*) FROM flow.step WHERE run_id=$1) AS steps, (SELECT count(*) FROM flow.timer WHERE run_id=$1) AS timers, (SELECT count(*) FROM flow.scope WHERE run_id=$1) AS scopes, (SELECT count(*) FROM flow.inbox WHERE run_id=$1 AND applied_at IS NOT NULL) AS applied").bind(run_id).fetch_one(pool).await?;
    for column in ["records", "steps", "timers", "scopes", "applied"] {
        assert_eq!(counts.try_get::<i64, _>(column)?, 0);
    }
    sqlx::query("UPDATE flow.budget SET ceiling = 10 WHERE project_id = 'direct-race'")
        .execute(pool)
        .await?;
    assert!(turn::save_batch(pool, &[(&lease, &save)]).await?);
    assert!(!turn::save_batch(pool, &[(&lease, &save)]).await?);
    let reserved: i64 =
        sqlx::query_scalar("SELECT reserved FROM flow.budget WHERE project_id = 'direct-race'")
            .fetch_one(pool)
            .await?;
    assert_eq!(reserved, 10);
    let records: i64 = sqlx::query_scalar("SELECT count(*) FROM flow.record WHERE run_id = $1")
        .bind(run_id)
        .fetch_one(pool)
        .await?;
    assert_eq!(records, 1);
    Ok(())
}
