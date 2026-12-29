use scarlett_runtime::flow::store::{expiry, runs, schema, shard, steps, types::StepKey};
use sqlx::PgPool;
use sqlx::types::Uuid;

async fn queued_step(
    pool: &PgPool,
    queue: &str,
    firing: i64,
) -> Result<(Uuid, StepKey), sqlx::Error> {
    schema::install(pool).await?;
    let project = format!("claims-project-{queue}-{firing}");
    let shard = shard::for_project(&project);
    sqlx::query("UPDATE flow.shard SET versions = ARRAY[1] WHERE shard = $1")
        .bind(shard)
        .execute(pool)
        .await?;
    let run_id = runs::start(
        pool,
        &project,
        &format!("run-{queue}-{firing}"),
        "{\"nodes\":[]}",
        1,
        "{}",
        None,
    )
    .await?;
    sqlx::query(
        "INSERT INTO flow.step (run_id, execution, firing, attempt, shard, queue, machine, repeat, body)
         VALUES ($1, 0, $2, 0, $3, $4, 'machine-a', 'safe', $5)",
    )
    .bind(run_id)
    .bind(firing)
    .bind(shard)
    .bind(queue)
    .bind(super::pack("{\"work\":1}"))
    .execute(pool)
    .await?;
    Ok((
        run_id,
        StepKey {
            run_id,
            execution: 0,
            firing,
            attempt: 0,
        },
    ))
}

async fn expire(pool: &PgPool, key: &StepKey) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE flow.step
         SET claim_until = clock_timestamp() - interval '1 second'
         WHERE run_id = $1 AND execution = $2 AND firing = $3 AND attempt = $4",
    )
    .bind(key.run_id)
    .bind(key.execution)
    .bind(key.firing)
    .bind(key.attempt)
    .execute(pool)
    .await?;
    Ok(())
}

#[tokio::test]
#[ignore]
async fn machine_preference_skips_pinned_work_then_falls_back_without_stealing()
-> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    schema::install(&db.pool).await?;
    let project = "claims-machine-preference";
    let shard_id = shard::for_project(project);
    sqlx::query("UPDATE flow.shard SET versions = ARRAY[1] WHERE shard = $1")
        .bind(shard_id)
        .execute(&db.pool)
        .await?;
    let run_id = runs::start(
        &db.pool,
        project,
        "machine-preference",
        "{\"nodes\":[]}",
        1,
        "{}",
        None,
    )
    .await?;
    for (firing, machine) in [(20_i64, "machine-a"), (21_i64, "")] {
        sqlx::query("INSERT INTO flow.step (run_id, execution, firing, attempt, shard, queue, machine, repeat, body) VALUES ($1, 0, $2, 0, $3, 'cpu', $4, 'safe', $5)")
            .bind(run_id).bind(firing).bind(shard_id).bind(machine).bind(super::pack("{\"work\":1}")).execute(&db.pool).await?;
    }
    let unrestricted = steps::claim(&db.pool, "cpu", "machine-b", "worker-b", 60_000)
        .await?
        .ok_or_else(|| sqlx::Error::Protocol("unrestricted claim missing".into()))?;
    assert_eq!(unrestricted.key.firing, 21);
    assert!(
        steps::claim(&db.pool, "cpu", "machine-b", "worker-b-2", 60_000)
            .await?
            .is_none()
    );
    let pinned = steps::claim(&db.pool, "cpu", "machine-a", "worker-a", 60_000)
        .await?
        .ok_or_else(|| sqlx::Error::Protocol("pinned claim missing".into()))?;
    assert_eq!(pinned.key.firing, 20);
    assert!(steps::complete(&db.pool, &unrestricted, "{\"ok\":true}").await?);
    assert!(steps::complete(&db.pool, &pinned, "{\"ok\":true}").await?);
    Ok(())
}

#[tokio::test]
#[ignore]
async fn claim_ttl_renewal_and_stale_completion_before_and_after_takeover()
-> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let (run_id, key) = queued_step(&db.pool, "cpu", 1).await?;
    let first = steps::claim(&db.pool, "cpu", "machine-a", "worker-a", 60_000)
        .await?
        .ok_or_else(|| sqlx::Error::Protocol("first claim missing".into()))?;
    assert_eq!(first.key, key);
    assert_eq!(
        steps::renew(&db.pool, &first, 60_000).await?,
        Some(String::new())
    );
    expire(&db.pool, &key).await?;
    assert_eq!(steps::renew(&db.pool, &first, 60_000).await?, None);
    assert!(!steps::complete(&db.pool, &first, "{\"stale\":\"before\"}").await?);
    expiry::sweep(&db.pool, 10).await?;
    let second = steps::claim(&db.pool, "cpu", "machine-a", "worker-a", 60_000)
        .await?
        .ok_or_else(|| sqlx::Error::Protocol("takeover claim missing".into()))?;
    assert_eq!(second.claim_no, first.claim_no + 1);
    assert_eq!(
        steps::renew(&db.pool, &second, 60_000).await?,
        Some(String::new())
    );
    assert!(!steps::complete(&db.pool, &first, "{\"stale\":\"after\"}").await?);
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
    assert_eq!(state, "running");
    let claim_count: i64 = sqlx::query_scalar(
        "SELECT claim_no FROM flow.step
         WHERE run_id = $1 AND execution = $2 AND firing = $3 AND attempt = $4",
    )
    .bind(key.run_id)
    .bind(key.execution)
    .bind(key.firing)
    .bind(key.attempt)
    .fetch_one(&db.pool)
    .await?;
    assert_eq!(claim_count, first.claim_no + 1);
    assert!(steps::complete(&db.pool, &second, "{\"ok\":true}").await?);
    let inbox_count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM flow.inbox
         WHERE run_id = $1 AND dedupe_key = 'step:0:1:0'",
    )
    .bind(run_id)
    .fetch_one(&db.pool)
    .await?;
    assert_eq!(inbox_count, 1);
    let stale_count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM flow.inbox
         WHERE run_id = $1 AND body = $2",
    )
    .bind(run_id)
    .bind(super::pack("{\"stale\":\"after\"}"))
    .fetch_one(&db.pool)
    .await?;
    assert_eq!(stale_count, 0);
    let winner: Vec<u8> = sqlx::query_scalar(
        "SELECT body FROM flow.inbox
         WHERE run_id = $1 AND dedupe_key = 'step:0:1:0'",
    )
    .bind(run_id)
    .fetch_one(&db.pool)
    .await?;
    assert_eq!(super::unpack(&winner), "{\"ok\":true}");
    Ok(())
}

#[tokio::test]
#[ignore]
async fn claims_are_isolated_by_queue() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let (cpu_run, cpu_key) = queued_step(&db.pool, "cpu", 1).await?;
    let (gpu_run, gpu_key) = queued_step(&db.pool, "gpu", 2).await?;
    let cpu = steps::claim(&db.pool, "cpu", "machine-a", "cpu-worker", 60_000)
        .await?
        .ok_or_else(|| sqlx::Error::Protocol("cpu claim missing".into()))?;
    assert_eq!(cpu.key, cpu_key);
    assert_eq!(cpu.key.run_id, cpu_run);
    assert!(
        steps::claim(&db.pool, "cpu", "machine-a", "cpu-worker-2", 60_000)
            .await?
            .is_none()
    );
    let gpu = steps::claim(&db.pool, "gpu", "machine-a", "gpu-worker", 60_000)
        .await?
        .ok_or_else(|| sqlx::Error::Protocol("gpu claim missing".into()))?;
    assert_eq!(gpu.key, gpu_key);
    assert_eq!(gpu.key.run_id, gpu_run);
    assert!(steps::complete(&db.pool, &cpu, "{\"cpu\":true}").await?);
    assert!(steps::complete(&db.pool, &gpu, "{\"gpu\":true}").await?);
    Ok(())
}

#[tokio::test]
#[ignore]
async fn due_control_timers_are_skipped_before_pinned_then_free_selection()
-> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let (due_timeout_run, due_timeout_key) = queued_step(&db.pool, "cpu", 1).await?;
    let (due_cancel_run, due_cancel_key) = queued_step(&db.pool, "cpu", 2).await?;
    let (future_free_run, future_free_key) = queued_step(&db.pool, "cpu", 3).await?;
    let (_, healthy_key) = queued_step(&db.pool, "cpu", 4).await?;

    sqlx::query("UPDATE flow.step SET machine = '' WHERE run_id = $1")
        .bind(future_free_run)
        .execute(&db.pool)
        .await?;
    for (key, kind, offset) in [
        (&due_timeout_key, "timeout", "-1 second"),
        (&due_cancel_key, "cancel_grace", "-1 second"),
        (&future_free_key, "timeout", "+1 hour"),
    ] {
        sqlx::query(
            "INSERT INTO flow.timer (run_id, execution, firing, attempt, kind, shard, due_at)
             SELECT $1, s.execution, s.firing, s.attempt, $2, s.shard,
                    clock_timestamp() + $3::interval
             FROM flow.step s
             WHERE s.run_id = $1 AND s.execution = $4 AND s.firing = $5 AND s.attempt = $6",
        )
        .bind(key.run_id)
        .bind(kind)
        .bind(offset)
        .bind(key.execution)
        .bind(key.firing)
        .bind(key.attempt)
        .execute(&db.pool)
        .await?;
    }

    let pinned = steps::claim(&db.pool, "cpu", "machine-a", "pinned-worker", 60_000)
        .await?
        .ok_or_else(|| sqlx::Error::Protocol("healthy pinned claim missing".into()))?;
    assert_eq!(pinned.key, healthy_key);
    assert_eq!(pinned.claim_no, 1);

    let free = steps::claim(&db.pool, "cpu", "machine-b", "free-worker", 60_000)
        .await?
        .ok_or_else(|| sqlx::Error::Protocol("future free claim missing".into()))?;
    assert_eq!(free.key, future_free_key);
    assert_eq!(free.claim_no, 1);

    for (run_id, key) in [
        (due_timeout_run, due_timeout_key),
        (due_cancel_run, due_cancel_key),
    ] {
        let claim_no: i64 = sqlx::query_scalar(
            "SELECT claim_no FROM flow.step
             WHERE run_id = $1 AND execution = $2 AND firing = $3 AND attempt = $4",
        )
        .bind(run_id)
        .bind(key.execution)
        .bind(key.firing)
        .bind(key.attempt)
        .fetch_one(&db.pool)
        .await?;
        assert_eq!(claim_no, 0);
    }
    assert!(steps::complete(&db.pool, &pinned, "{\"ok\":true}").await?);
    assert!(steps::complete(&db.pool, &free, "{\"ok\":true}").await?);
    Ok(())
}

#[tokio::test]
#[ignore]
async fn five_failed_claims_settle_once_without_sixth_external_run() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let (run_id, key) = queued_step(&db.pool, "model", 7).await?;
    let mut claims = Vec::new();
    for index in 0..5 {
        let claim = steps::claim(
            &db.pool,
            "model",
            "machine-a",
            &format!("crasher-{index}"),
            60_000,
        )
        .await?
        .ok_or_else(|| sqlx::Error::Protocol("claim missing during crash loop".into()))?;
        claims.push(claim);
        expire(&db.pool, &key).await?;
        expiry::sweep(&db.pool, 10).await?;
    }
    assert!(
        steps::claim(&db.pool, "model", "machine-a", "crasher-six", 60_000)
            .await?
            .is_none()
    );
    for claim in claims {
        assert!(!steps::complete(&db.pool, &claim, "{\"late\":true}").await?);
    }
    let worker_lost: Vec<Vec<u8>> = sqlx::query_scalar(
        "SELECT body FROM flow.inbox
         WHERE run_id = $1 AND dedupe_key = 'step:0:7:0'",
    )
    .bind(run_id)
    .fetch_all(&db.pool)
    .await?;
    assert_eq!(worker_lost.len(), 1);
    assert!(super::unpack(&worker_lost[0]).contains("worker_lost"));
    let claim_no: i64 = sqlx::query_scalar(
        "SELECT claim_no FROM flow.step
         WHERE run_id = $1 AND execution = 0 AND firing = 7 AND attempt = 0",
    )
    .bind(run_id)
    .fetch_one(&db.pool)
    .await?;
    assert_eq!(claim_no, 5);
    let stale_rows: i64 =
        sqlx::query_scalar("SELECT count(*) FROM flow.inbox WHERE run_id = $1 AND body = $2")
            .bind(run_id)
            .bind(super::pack("{\"late\":true}"))
            .fetch_one(&db.pool)
            .await?;
    assert_eq!(stale_rows, 0);
    Ok(())
}
