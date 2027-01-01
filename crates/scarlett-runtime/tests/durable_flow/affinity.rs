use scarlett_runtime::flow::store::{steps, types::StepKey, workspaces};
use sqlx::PgPool;

async fn seed(
    pool: &PgPool,
    queue: &str,
    machine: &str,
    firing: i64,
    age_seconds: i64,
    state: &str,
) -> Result<StepKey, sqlx::Error> {
    let run_id = crate::seed_run(
        pool,
        "affinity-project",
        &format!("{queue}-{machine}-{firing}-{age_seconds}-{state}"),
        "{\"nodes\":[]}",
        1,
        "{}",
        None,
    )
    .await?;
    let shard: i16 = sqlx::query_scalar("SELECT shard FROM flow.run WHERE run_id = $1")
        .bind(run_id)
        .fetch_one(pool)
        .await?;
    sqlx::query(
        "INSERT INTO flow.step (run_id, execution, firing, attempt, shard, queue, machine, repeat, body, state, claimed_by, claim_until, created_at)
         VALUES ($1, 0, $2, 0, $3, $4, $5, 'safe', $6, $7,
                 CASE WHEN $7 = 'running' THEN 'existing-worker' ELSE NULL END,
                 CASE WHEN $7 = 'running' THEN clock_timestamp() + interval '1 hour' ELSE NULL END,
                 clock_timestamp() - ($8::bigint * interval '1 second'))",
    )
    .bind(run_id)
    .bind(firing)
    .bind(shard)
    .bind(queue)
    .bind(machine)
    .bind(super::pack("{}"))
    .bind(state)
    .bind(age_seconds)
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
async fn claim_prefers_machine_then_global_and_excludes_other_machine() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let machine_key = seed(pool, "render", "machine-a", 1, 30, "queued").await?;
    let global_key = seed(pool, "render", "", 2, 20, "queued").await?;
    let other_key = seed(pool, "render", "machine-b", 3, 40, "queued").await?;

    let first = steps::claim(pool, "render", "machine-a", "worker-a", 30_000)
        .await?
        .ok_or_else(|| sqlx::Error::Protocol("machine-affine claim missing".into()))?;
    assert_eq!(first.key, machine_key);
    assert!(steps::complete(pool, &first, "{\"ok\":true}").await?);

    let second = steps::claim(pool, "render", "machine-a", "worker-a", 30_000)
        .await?
        .ok_or_else(|| sqlx::Error::Protocol("global claim missing".into()))?;
    assert_eq!(second.key, global_key);
    assert!(steps::complete(pool, &second, "{\"ok\":true}").await?);
    assert!(
        steps::claim(pool, "render", "machine-a", "worker-a", 30_000)
            .await?
            .is_none()
    );
    let other = steps::claim(pool, "render", "machine-b", "worker-b", 30_000)
        .await?
        .ok_or_else(|| sqlx::Error::Protocol("other-machine claim missing".into()))?;
    assert_eq!(other.key, other_key);
    Ok(())
}

#[tokio::test]
#[ignore]
async fn claim_keeps_queues_isolated() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let cpu_key = seed(pool, "cpu", "machine-a", 1, 10, "queued").await?;
    let gpu_key = seed(pool, "gpu", "machine-a", 2, 10, "queued").await?;

    let cpu = steps::claim(pool, "cpu", "machine-a", "cpu-worker", 30_000)
        .await?
        .ok_or_else(|| sqlx::Error::Protocol("cpu claim missing".into()))?;
    assert_eq!(cpu.key, cpu_key);
    assert!(
        steps::claim(pool, "cpu", "machine-a", "cpu-worker-2", 30_000)
            .await?
            .is_none()
    );
    let gpu = steps::claim(pool, "gpu", "machine-a", "gpu-worker", 30_000)
        .await?
        .ok_or_else(|| sqlx::Error::Protocol("gpu claim missing".into()))?;
    assert_eq!(gpu.key, gpu_key);
    Ok(())
}

#[tokio::test]
#[ignore]
async fn claim_uses_oldest_machine_affine_step_and_skips_in_flight_head() -> Result<(), sqlx::Error>
{
    let db = super::fixture().await?;
    let pool = &db.pool;
    let in_flight = seed(pool, "batch", "machine-a", 1, 100, "running").await?;
    let oldest_queued = seed(pool, "batch", "machine-a", 2, 80, "queued").await?;
    let newer_queued = seed(pool, "batch", "machine-a", 3, 20, "queued").await?;

    let claim = steps::claim(pool, "batch", "machine-a", "batch-worker", 30_000)
        .await?
        .ok_or_else(|| sqlx::Error::Protocol("queued claim missing".into()))?;
    assert_eq!(claim.key, oldest_queued);
    assert_ne!(claim.key, in_flight);
    assert!(steps::complete(pool, &claim, "{\"ok\":true}").await?);

    let next = steps::claim(pool, "batch", "machine-a", "batch-worker", 30_000)
        .await?
        .ok_or_else(|| sqlx::Error::Protocol("second queued claim missing".into()))?;
    assert_eq!(next.key, newer_queued);
    Ok(())
}

#[tokio::test]
#[ignore]
async fn concurrent_machine_claimers_keep_pinned_and_wildcard_steps_owned_correctly()
-> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let a_key = seed(pool, "compile", "machine-a", 1, 30, "queued").await?;
    let b_key = seed(pool, "compile", "machine-b", 2, 30, "queued").await?;
    let wildcard_key = seed(pool, "compile", "", 3, 30, "queued").await?;
    let barrier = std::sync::Arc::new(tokio::sync::Barrier::new(3));
    let a_barrier = barrier.clone();
    let a_pool = pool.clone();
    let a_task = tokio::spawn(async move {
        a_barrier.wait().await;
        steps::claim(&a_pool, "compile", "machine-a", "owner-a", 30_000).await
    });
    let b_barrier = barrier.clone();
    let b_pool = pool.clone();
    let b_task = tokio::spawn(async move {
        b_barrier.wait().await;
        steps::claim(&b_pool, "compile", "machine-b", "owner-b", 30_000).await
    });
    barrier.wait().await;
    let a = a_task
        .await
        .map_err(|error| sqlx::Error::Protocol(error.to_string()))??
        .ok_or_else(|| sqlx::Error::Protocol("machine-a claim missing".into()))?;
    let b = b_task
        .await
        .map_err(|error| sqlx::Error::Protocol(error.to_string()))??
        .ok_or_else(|| sqlx::Error::Protocol("machine-b claim missing".into()))?;
    assert_eq!(a.key, a_key);
    assert_eq!(b.key, b_key);
    assert_ne!(a.key, b.key);

    let rows = sqlx::query_as::<_, (String, Option<String>)>(
        "SELECT machine, claimed_by FROM flow.step
         WHERE run_id IN ($1, $2, $3) ORDER BY machine, claimed_by",
    )
    .bind(a_key.run_id)
    .bind(b_key.run_id)
    .bind(wildcard_key.run_id)
    .fetch_all(pool)
    .await?;
    assert_eq!(rows.len(), 3);
    assert!(
        rows.iter()
            .any(|(machine, owner)| machine == "machine-a" && owner.as_deref() == Some("owner-a"))
    );
    assert!(
        rows.iter()
            .any(|(machine, owner)| machine == "machine-b" && owner.as_deref() == Some("owner-b"))
    );
    assert!(
        rows.iter()
            .any(|(machine, owner)| machine.is_empty() && owner.is_none())
    );
    Ok(())
}

#[tokio::test]
#[ignore]
async fn releasing_scope_stays_on_machine_until_reclaimed_and_old_claim_cannot_release()
-> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let run_id =
        crate::seed_run(pool, "affinity-scope", "lost-release", "{}", 1, "{}", None).await?;
    let shard: i16 = sqlx::query_scalar("SELECT shard FROM flow.run WHERE run_id = $1")
        .bind(run_id)
        .fetch_one(pool)
        .await?;
    sqlx::query("INSERT INTO flow.scope (run_id, shard, execution, scope, queue, state, machine, sandbox_ref, claim_no, claim_until, claimed_by) VALUES ($1, $2, 0, 9, 'sandbox', 'releasing', 'machine-a', 'sandbox://held', 3, clock_timestamp() - interval '1 second', 'old-owner')").bind(run_id).bind(shard).execute(pool).await?;
    assert!(
        workspaces::claim(pool, "sandbox", "machine-b", "owner-b", 30_000)
            .await?
            .is_none()
    );
    let first = workspaces::claim(pool, "sandbox", "machine-a", "owner-a", 30_000)
        .await?
        .ok_or_else(|| sqlx::Error::Protocol("machine-a reclaim missing".into()))?;
    sqlx::query("UPDATE flow.scope SET claim_until = clock_timestamp() - interval '1 second' WHERE run_id = $1 AND execution = 0 AND scope = 9").bind(run_id).execute(pool).await?;
    let second = workspaces::claim(pool, "sandbox", "machine-a", "owner-a-2", 30_000)
        .await?
        .ok_or_else(|| sqlx::Error::Protocol("second machine-a reclaim missing".into()))?;
    assert!(second.claim_no > first.claim_no);
    assert!(!workspaces::complete(pool, &first, None).await?);
    assert!(workspaces::complete(pool, &second, None).await?);
    Ok(())
}
