use scarlett_runtime::flow::store::{expiry, steps, types::StepKey};
use sqlx::PgPool;
use sqlx::types::Uuid;

async fn queued_step(
    pool: &PgPool,
    queue: &str,
    firing: i64,
) -> Result<(Uuid, StepKey), sqlx::Error> {
    let project = format!("claims-project-{queue}-{firing}");
    let run_id = crate::seed_run(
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
         SELECT run_id, 0, $2, 0, shard, $3, 'machine-a', 'safe', $4
         FROM flow.run WHERE run_id = $1",
    )
    .bind(run_id)
    .bind(firing)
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
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn claim_sets_started_at_and_terminal_paths_set_finished_at() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let (run_id, key) = queued_step(pool, "cpu-times", 77).await?;
    assert_eq!(step_times(pool, &key).await?, (None, None));

    let claim = steps::claim(pool, "cpu-times", "machine-a", "owner-times", 30_000)
        .await?
        .ok_or(sqlx::Error::RowNotFound)?;
    assert_eq!(claim.key, key);
    let (started, finished) = step_times(pool, &key).await?;
    assert!(started.is_some());
    assert_eq!(finished, None);

    sqlx::query(
        "UPDATE flow.step SET claim_until = clock_timestamp() - interval '1 second'
         WHERE run_id = $1 AND execution = $2 AND firing = $3 AND attempt = $4",
    )
    .bind(key.run_id)
    .bind(key.execution)
    .bind(key.firing)
    .bind(key.attempt)
    .execute(pool)
    .await?;
    expiry::sweep(pool, 100).await?;
    let reclaimed = steps::claim(pool, "cpu-times", "machine-a", "owner-times-2", 30_000)
        .await?
        .ok_or(sqlx::Error::RowNotFound)?;
    let (restarted, cleared) = step_times(pool, &key).await?;
    assert!(restarted.is_some());
    assert_ne!(restarted.as_deref(), started.as_deref());
    assert_eq!(cleared, None);

    let lease = super::lease(pool, run_id, "owner-times-2").await?;
    assert!(
        scarlett_runtime::flow::store::turn::save(
            pool,
            &lease,
            &scarlett_runtime::flow::store::types::Save {
                completed: vec![(reclaimed.key, 0)],
                ..Default::default()
            },
        )
        .await?
    );
    let (after_done, done) = step_times(pool, &key).await?;
    assert_eq!(after_done, restarted);
    assert!(done.is_some());

    let (other_id, other_key) = queued_step(pool, "cpu-times", 78).await?;
    let other = steps::claim(pool, "cpu-times", "machine-a", "owner-times-3", 30_000)
        .await?
        .ok_or(sqlx::Error::RowNotFound)?;
    assert_eq!(other.key, other_key);
    let (other_started, _) = step_times(pool, &other_key).await?;
    assert!(other_started.is_some());
    sqlx::query(
        "UPDATE flow.step SET signal = 'cancel'
         WHERE run_id = $1 AND execution = $2 AND firing = $3 AND attempt = $4",
    )
    .bind(other_key.run_id)
    .bind(other_key.execution)
    .bind(other_key.firing)
    .bind(other_key.attempt)
    .execute(pool)
    .await?;
    assert!(steps::acknowledge_cancel(pool, &other).await?);
    let (other_after, other_finished) = step_times(pool, &other_key).await?;
    assert_eq!(other_after, other_started);
    assert!(other_finished.is_some());
    assert_ne!(other_id, run_id);
    Ok(())
}

async fn step_times(
    pool: &PgPool,
    key: &StepKey,
) -> Result<(Option<String>, Option<String>), sqlx::Error> {
    use sqlx::Row;
    let row = sqlx::query(
        "SELECT started_at::text AS started, finished_at::text AS finished
         FROM flow.step
         WHERE run_id = $1 AND execution = $2 AND firing = $3 AND attempt = $4",
    )
    .bind(key.run_id)
    .bind(key.execution)
    .bind(key.firing)
    .bind(key.attempt)
    .fetch_one(pool)
    .await?;
    Ok((row.try_get("started")?, row.try_get("finished")?))
}

#[tokio::test]
#[ignore]
async fn machine_preference_skips_pinned_work_then_falls_back_without_stealing()
-> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let project = "claims-machine-preference";
    let run_id = crate::seed_run(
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
        sqlx::query(
            "INSERT INTO flow.step (run_id, execution, firing, attempt, shard, queue, machine, repeat, body)
             SELECT run_id, 0, $2, 0, shard, 'cpu', $3, 'safe', $4
             FROM flow.run WHERE run_id = $1",
        )
        .bind(run_id)
        .bind(firing)
        .bind(machine)
        .bind(super::pack("{\"work\":1}"))
        .execute(&db.pool)
        .await?;
    }
    let unrestricted = steps::claim(&db.pool, "cpu", "machine-b", "worker-b", 30_000)
        .await?
        .ok_or_else(|| sqlx::Error::Protocol("unrestricted claim missing".into()))?;
    assert_eq!(unrestricted.key.firing, 21);
    assert!(
        steps::claim(&db.pool, "cpu", "machine-b", "worker-b-2", 30_000)
            .await?
            .is_none()
    );
    let pinned = steps::claim(&db.pool, "cpu", "machine-a", "worker-a", 30_000)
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
    let first = steps::claim(&db.pool, "cpu", "machine-a", "worker-a", 30_000)
        .await?
        .ok_or_else(|| sqlx::Error::Protocol("first claim missing".into()))?;
    assert_eq!(first.key, key);
    assert_eq!(
        steps::renew(&db.pool, &first, 30_000).await?,
        Some(String::new())
    );
    expire(&db.pool, &key).await?;
    assert_eq!(steps::renew(&db.pool, &first, 30_000).await?, None);
    assert!(!steps::complete(&db.pool, &first, "{\"stale\":\"before\"}").await?);
    expiry::sweep(&db.pool, 10).await?;
    let second = steps::claim(&db.pool, "cpu", "machine-a", "worker-a", 30_000)
        .await?
        .ok_or_else(|| sqlx::Error::Protocol("takeover claim missing".into()))?;
    assert_eq!(second.claim_no, first.claim_no + 1);
    assert_eq!(
        steps::renew(&db.pool, &second, 30_000).await?,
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
    let cpu = steps::claim(&db.pool, "cpu", "machine-a", "cpu-worker", 30_000)
        .await?
        .ok_or_else(|| sqlx::Error::Protocol("cpu claim missing".into()))?;
    assert_eq!(cpu.key, cpu_key);
    assert_eq!(cpu.key.run_id, cpu_run);
    assert!(
        steps::claim(&db.pool, "cpu", "machine-a", "cpu-worker-2", 30_000)
            .await?
            .is_none()
    );
    let gpu = steps::claim(&db.pool, "gpu", "machine-a", "gpu-worker", 30_000)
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

    let pinned = steps::claim(&db.pool, "cpu", "machine-a", "pinned-worker", 30_000)
        .await?
        .ok_or_else(|| sqlx::Error::Protocol("healthy pinned claim missing".into()))?;
    assert_eq!(pinned.key, healthy_key);
    assert_eq!(pinned.claim_no, 1);

    let free = steps::claim(&db.pool, "cpu", "machine-b", "free-worker", 30_000)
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
            30_000,
        )
        .await?
        .ok_or_else(|| sqlx::Error::Protocol("claim missing during crash loop".into()))?;
        claims.push(claim);
        expire(&db.pool, &key).await?;
        expiry::sweep(&db.pool, 10).await?;
    }
    assert!(
        steps::claim(&db.pool, "model", "machine-a", "crasher-six", 30_000)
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
