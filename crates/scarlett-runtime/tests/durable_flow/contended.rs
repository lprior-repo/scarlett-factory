use scarlett_runtime::flow::store::{shard, steps};
use std::sync::Arc;
use tokio::sync::Barrier;

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn duplicate_starts_have_one_run_and_one_durable_effect() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let workers = 16;
    let barrier = Arc::new(Barrier::new(workers + 1));
    let mut tasks = Vec::with_capacity(workers);
    for _ in 0..workers {
        let pool = pool.clone();
        let barrier = Arc::clone(&barrier);
        tasks.push(tokio::spawn(async move {
            barrier.wait().await;
            crate::seed_run(
                &pool,
                "contended-start",
                "same-key",
                "{\"node\":\"start\"}",
                7,
                "{}",
                None,
            )
            .await
        }));
    }
    barrier.wait().await;
    let mut run_ids = Vec::with_capacity(workers);
    for task in tasks {
        run_ids.push(
            task.await
                .map_err(|error| sqlx::Error::Protocol(error.to_string().into()))??,
        );
    }
    assert!(run_ids.windows(2).all(|ids| ids[0] == ids[1]));
    let run_count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM flow.run WHERE project_id = 'contended-start' AND start_key = 'same-key'",
    )
    .fetch_one(pool)
    .await?;
    assert_eq!(run_count, 1);
    let effect_count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM flow.inbox WHERE run_id = $1 AND dedupe_key = 'start'",
    )
    .bind(run_ids[0])
    .fetch_one(pool)
    .await?;
    assert_eq!(effect_count, 1);
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn simultaneous_workers_claim_and_complete_each_step_once() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let worker_count = 12;
    let queue = "shared";
    let mut run_ids = Vec::with_capacity(worker_count);
    for index in 0..worker_count {
        let run = crate::seed_run(
            pool,
            "contended-steps",
            &format!("batch-{index}"),
            "{}",
            3,
            "{}",
            None,
        )
        .await?;
        let run_shard: i16 = sqlx::query_scalar("SELECT shard FROM flow.run WHERE run_id = $1")
            .bind(run)
            .fetch_one(pool)
            .await?;
        sqlx::query(
            "INSERT INTO flow.step
             (run_id, execution, firing, attempt, shard, queue, machine, repeat, body)
             VALUES ($1, 0, 0, 0, $2, $3, '', 'safe', $4)",
        )
        .bind(run)
        .bind(run_shard)
        .bind(queue)
        .bind(super::pack(&format!("{{\"worker\":{index}}}")))
        .execute(pool)
        .await?;
        run_ids.push(run);
    }
    let barrier = Arc::new(Barrier::new(worker_count + 1));
    let mut tasks = Vec::with_capacity(worker_count);
    for index in 0..worker_count {
        let pool = pool.clone();
        let barrier = Arc::clone(&barrier);
        tasks.push(tokio::spawn(async move {
            barrier.wait().await;
            let claim = steps::claim(
                &pool,
                queue,
                "machine-a",
                &format!("worker-{index}"),
                30_000,
            )
            .await?;
            let Some(claim) = claim else {
                return Err(sqlx::Error::Protocol("worker failed to claim".into()));
            };
            let fence = (
                claim.key.run_id,
                claim.key.firing,
                claim.key.attempt,
                claim.claim_no,
            );
            if !steps::complete(&pool, &claim, &format!("{{\"worker\":{index}}}")).await? {
                return Err(sqlx::Error::Protocol(
                    "winning worker failed to complete".into(),
                ));
            }
            Ok::<_, sqlx::Error>(fence)
        }));
    }
    barrier.wait().await;
    let mut fences = Vec::with_capacity(worker_count);
    for task in tasks {
        fences.push(
            task.await
                .map_err(|error| sqlx::Error::Protocol(error.to_string().into()))??,
        );
    }
    fences.sort_unstable();
    assert!(fences.windows(2).all(|items| items[0] != items[1]));
    let done_count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM flow.step WHERE run_id = ANY($1) AND state = 'done'",
    )
    .bind(&run_ids)
    .fetch_one(pool)
    .await?;
    assert_eq!(done_count, worker_count as i64);
    let effect_count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM flow.inbox WHERE run_id = ANY($1) AND dedupe_key LIKE 'step:%'",
    )
    .bind(&run_ids)
    .fetch_one(pool)
    .await?;
    assert_eq!(effect_count, worker_count as i64);
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn workers_with_missing_version_cannot_steal_the_shard() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let project = "contended-version";
    let run = crate::seed_run(pool, project, "pinned", "{}", 11, "{}", None).await?;
    let run_shard: i16 = sqlx::query_scalar("SELECT shard FROM flow.run WHERE run_id = $1")
        .bind(run)
        .fetch_one(pool)
        .await?;
    let workers = 10;
    let barrier = Arc::new(Barrier::new(workers + 1));
    let mut tasks = Vec::with_capacity(workers);
    for index in 0..workers {
        let pool = pool.clone();
        let barrier = Arc::clone(&barrier);
        tasks.push(tokio::spawn(async move {
            barrier.wait().await;
            shard::claim(
                &pool,
                run_shard,
                &format!("old-worker-{index}"),
                &[10],
                30_000,
            )
            .await
        }));
    }
    barrier.wait().await;
    for task in tasks {
        assert!(
            task.await
                .map_err(|error| sqlx::Error::Protocol(error.to_string().into()))??
                .is_none()
        );
    }
    let lease = shard::claim(pool, run_shard, "current-worker", &[11], 30_000)
        .await?
        .ok_or_else(|| sqlx::Error::Protocol("current worker could not claim".into()))?;
    assert_eq!(lease.shard, run_shard);
    let run_count: i64 = sqlx::query_scalar("SELECT count(*) FROM flow.run WHERE run_id = $1")
        .bind(run)
        .fetch_one(pool)
        .await?;
    assert_eq!(run_count, 1);
    Ok(())
}
