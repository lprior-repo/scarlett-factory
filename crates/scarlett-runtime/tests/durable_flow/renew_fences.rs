use scarlett_runtime::flow::store::{schema, shard, steps, turn, types::*};
use sqlx::{PgPool, Postgres, Row, Transaction};
use std::sync::Arc;
use tokio::sync::Barrier;
use uuid::Uuid;

async fn run(pool: &PgPool, key: &str) -> Result<Uuid, sqlx::Error> {
    crate::seed_run(pool, "renew-fences", key, "{}", 1, "{}", None).await
}

async fn run_shard(pool: &PgPool, run_id: Uuid) -> Result<i16, sqlx::Error> {
    sqlx::query_scalar("SELECT shard FROM flow.run WHERE run_id = $1")
        .bind(run_id)
        .fetch_one(pool)
        .await
}

async fn pending(pool: &PgPool, run_id: Uuid) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT inbox_id FROM flow.inbox WHERE run_id = $1 AND applied_at IS NULL ORDER BY inbox_id LIMIT 1",
    )
    .bind(run_id)
    .fetch_one(pool)
    .await
}

fn lease_copy(lease: &Lease) -> Lease {
    Lease {
        shard: lease.shard,
        run_id: lease.run_id,
        execution: lease.execution,
        next_seq: lease.next_seq,
        lease_no: lease.lease_no,
        owner: lease.owner.clone(),
        digest: lease.digest.clone(),
        version: lease.version,
    }
}

fn claim_copy(claim: &StepClaim) -> StepClaim {
    StepClaim {
        key: claim.key,
        claim_no: claim.claim_no,
        owner: claim.owner.clone(),
        body: claim.body.clone(),
        signal: claim.signal.clone(),
        repeat: claim.repeat,
    }
}

async fn lock_and_expire_shard<'a>(
    pool: &'a PgPool,
    shard_id: i16,
) -> Result<Transaction<'a, Postgres>, sqlx::Error> {
    let mut tx = pool.begin().await?;
    sqlx::query("SELECT shard FROM flow.shard WHERE shard = $1 FOR UPDATE")
        .bind(shard_id)
        .execute(&mut *tx)
        .await?;
    sqlx::query(
        "UPDATE flow.shard SET lease_until = clock_timestamp() - interval '1 second'
         WHERE shard = $1",
    )
    .bind(shard_id)
    .execute(&mut *tx)
    .await?;
    Ok(tx)
}

async fn lock_and_expire_step<'a>(
    pool: &'a PgPool,
    shard_id: i16,
    key: &StepKey,
) -> Result<Transaction<'a, Postgres>, sqlx::Error> {
    let mut tx = pool.begin().await?;
    sqlx::query("SELECT shard FROM flow.shard WHERE shard = $1 FOR UPDATE")
        .bind(shard_id)
        .execute(&mut *tx)
        .await?;
    sqlx::query(
        "SELECT run_id FROM flow.step
         WHERE run_id = $1 AND execution = $2 AND firing = $3 AND attempt = $4 FOR UPDATE",
    )
    .bind(key.run_id)
    .bind(key.execution)
    .bind(key.firing)
    .bind(key.attempt)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "UPDATE flow.step SET claim_until = clock_timestamp() - interval '1 second'
         WHERE run_id = $1 AND execution = $2 AND firing = $3 AND attempt = $4",
    )
    .bind(key.run_id)
    .bind(key.execution)
    .bind(key.firing)
    .bind(key.attempt)
    .execute(&mut *tx)
    .await?;
    Ok(tx)
}

async fn lock_budget<'a>(
    pool: &'a PgPool,
    project: &str,
) -> Result<(Transaction<'a, Postgres>, i32), sqlx::Error> {
    let mut tx = pool.begin().await?;
    sqlx::query("SELECT project_id FROM flow.budget WHERE project_id = $1 FOR UPDATE")
        .bind(project)
        .execute(&mut *tx)
        .await?;
    let pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut *tx)
        .await?;
    Ok((tx, pid))
}

async fn lock_timer<'a>(pool: &'a PgPool) -> Result<(Transaction<'a, Postgres>, i32), sqlx::Error> {
    let mut tx = pool.begin().await?;
    sqlx::query("LOCK TABLE flow.timer IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *tx)
        .await?;
    let pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut *tx)
        .await?;
    Ok((tx, pid))
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn stale_save_after_budget_wait_does_not_write_effects() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    schema::install(pool).await?;
    sqlx::query("INSERT INTO flow.budget (project_id, ceiling) VALUES ('renew-fences', 100) ON CONFLICT (project_id) DO UPDATE SET ceiling = EXCLUDED.ceiling")
        .execute(pool)
        .await?;
    let run_id = run(pool, "budget-lock").await?;
    let lease = super::lease(pool, run_id, "owner-a").await?;
    let shard_id = lease.shard;
    let inbox_id = pending(pool, run_id).await?;
    sqlx::query("UPDATE flow.shard SET lease_until = clock_timestamp() + interval '500 milliseconds' WHERE shard = $1")
        .bind(shard_id)
        .execute(pool)
        .await?;
    let (blocker, blocker_pid) = lock_budget(pool, "renew-fences").await?;
    let save_pool = pool.clone();
    let save_lease = lease_copy(&lease);
    let save = tokio::spawn(async move {
        let save_value = Save {
            applied: vec![inbox_id],
            records: vec![Record {
                origin: "host".into(),
                body: "{\"stale\":true}".into(),
            }],
            reserve: 1,
            ..Save::default()
        };
        turn::save(&save_pool, &save_lease, &save_value).await
    });
    let mut waiting = false;
    for _ in 0..100 {
        let count: i64 = sqlx::query_scalar("SELECT count(*) FROM pg_stat_activity WHERE datname = current_database() AND wait_event_type = 'Lock' AND $1 = ANY(pg_blocking_pids(pid))")
            .bind(blocker_pid)
            .fetch_one(pool)
            .await?;
        if count > 0 {
            waiting = true;
            break;
        }
        tokio::task::yield_now().await;
    }
    assert!(waiting);
    sqlx::query(
        "SELECT pg_sleep(GREATEST(0, EXTRACT(EPOCH FROM lease_until - clock_timestamp()))::float8)
         FROM flow.shard WHERE shard = $1",
    )
    .bind(shard_id)
    .execute(pool)
    .await?;
    let expired: bool = sqlx::query_scalar(
        "SELECT lease_until <= clock_timestamp() FROM flow.shard WHERE shard = $1",
    )
    .bind(shard_id)
    .fetch_one(pool)
    .await?;
    assert!(expired);
    blocker.commit().await?;
    assert!(
        !save
            .await
            .map_err(|e| sqlx::Error::Protocol(e.to_string().into()))??
    );
    let records: i64 = sqlx::query_scalar("SELECT count(*) FROM flow.record WHERE run_id = $1")
        .bind(run_id)
        .fetch_one(pool)
        .await?;
    assert_eq!(records, 0);
    let reserved: i64 =
        sqlx::query_scalar("SELECT reserved FROM flow.budget WHERE project_id = 'renew-fences'")
            .fetch_one(pool)
            .await?;
    assert_eq!(reserved, 0);
    let applied: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM flow.inbox WHERE run_id = $1 AND applied_at IS NOT NULL",
    )
    .bind(run_id)
    .fetch_one(pool)
    .await?;
    assert_eq!(applied, 0);
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn timer_lock_fences_expired_remote_renewal_and_completion() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    schema::install(pool).await?;
    let run_id = run(pool, "timer-lock").await?;
    let shard_id = run_shard(pool, run_id).await?;
    sqlx::query("INSERT INTO flow.step (run_id, shard, execution, firing, attempt, queue, machine, repeat, body) VALUES ($1, $2, 0, 52, 0, 'cpu', 'machine-a', 'safe', $3), ($1, $2, 0, 53, 0, 'cpu', 'machine-a', 'safe', $3)")
        .bind(run_id).bind(shard_id).bind(super::pack("{\"work\":true}"))
        .execute(pool).await?;
    let renewal_claim = steps::claim(pool, "cpu", "machine-a", "worker-a", 30_000)
        .await?
        .ok_or(sqlx::Error::RowNotFound)?;
    let completion_claim = steps::claim(pool, "cpu", "machine-a", "worker-a", 30_000)
        .await?
        .ok_or(sqlx::Error::RowNotFound)?;
    sqlx::query("UPDATE flow.step SET claim_until = clock_timestamp() + interval '500 milliseconds' WHERE run_id = $1 AND execution = 0 AND firing IN (52, 53) AND attempt = 0")
        .bind(run_id).execute(pool).await?;
    let (blocker, blocker_pid) = lock_timer(pool).await?;
    let renew_pool = pool.clone();
    let renew_claim = claim_copy(&renewal_claim);
    let renewal =
        tokio::spawn(async move { steps::renew(&renew_pool, &renew_claim, 30_000).await });
    let complete_pool = pool.clone();
    let complete_claim = claim_copy(&completion_claim);
    let completion = tokio::spawn(async move {
        steps::complete(&complete_pool, &complete_claim, "{\"stale\":true}").await
    });
    let waiting = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            let count: i64 = sqlx::query_scalar("SELECT count(*) FROM pg_stat_activity WHERE datname = current_database() AND wait_event_type = 'Lock' AND $1 = ANY(pg_blocking_pids(pid))")
                .bind(blocker_pid).fetch_one(pool).await?;
            if count >= 2 { return Ok::<(), sqlx::Error>(()); }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    }).await.map_err(|_| sqlx::Error::Protocol("timer waiters did not block".into()))?;
    waiting?;
    sqlx::query("SELECT pg_sleep(GREATEST(0, (SELECT max(EXTRACT(EPOCH FROM claim_until - clock_timestamp())) FROM flow.step WHERE run_id = $1 AND execution = 0 AND firing IN (52, 53) AND attempt = 0))::float8)")
        .bind(run_id).execute(pool).await?;
    let expired: i64 = sqlx::query_scalar("SELECT count(*) FROM flow.step WHERE run_id = $1 AND execution = 0 AND firing IN (52, 53) AND attempt = 0 AND claim_until <= clock_timestamp()")
        .bind(run_id).fetch_one(pool).await?;
    assert_eq!(expired, 2);
    blocker.commit().await?;
    assert!(
        renewal
            .await
            .map_err(|e| sqlx::Error::Protocol(e.to_string().into()))??
            .is_none()
    );
    assert!(
        !completion
            .await
            .map_err(|e| sqlx::Error::Protocol(e.to_string().into()))??
    );
    let inbox: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM flow.inbox WHERE run_id = $1 AND dedupe_key LIKE 'step:%'",
    )
    .bind(run_id)
    .fetch_one(pool)
    .await?;
    assert_eq!(inbox, 0);
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn cancel_ack_refuses_expired_and_cross_owner_claims() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    schema::install(pool).await?;
    let run_id = run(pool, "cancel-ack").await?;
    let shard_id = run_shard(pool, run_id).await?;
    sqlx::query("INSERT INTO flow.step (run_id, shard, execution, firing, attempt, queue, machine, repeat, body) VALUES ($1, $2, 0, 61, 0, 'cpu', 'machine-a', 'safe', $3), ($1, $2, 0, 62, 0, 'cpu', 'machine-a', 'safe', $3)")
        .bind(run_id).bind(shard_id).bind(super::pack("{\"work\":true}"))
        .execute(pool).await?;
    let expired = steps::claim(pool, "cpu", "machine-a", "worker-a", 30_000)
        .await?
        .ok_or(sqlx::Error::RowNotFound)?;
    let cross_owner = steps::claim(pool, "cpu", "machine-a", "worker-a", 30_000)
        .await?
        .ok_or(sqlx::Error::RowNotFound)?;
    sqlx::query("UPDATE flow.step SET signal = 'cancel', claim_until = CASE firing WHEN 61 THEN clock_timestamp() - interval '1 second' ELSE clock_timestamp() + interval '30 seconds' END WHERE run_id = $1 AND execution = 0 AND firing IN (61, 62) AND attempt = 0").bind(run_id).execute(pool).await?;
    let mut wrong_owner = claim_copy(&cross_owner);
    wrong_owner.owner = "worker-b".into();
    assert!(!steps::acknowledge_cancel(pool, &expired).await?);
    assert!(!steps::acknowledge_cancel(pool, &wrong_owner).await?);
    let results: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM flow.inbox WHERE run_id = $1 AND dedupe_key LIKE 'step:%'",
    )
    .bind(run_id)
    .fetch_one(pool)
    .await?;
    assert_eq!(results, 0);
    let states: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM flow.step WHERE run_id = $1 AND state = 'running'",
    )
    .bind(run_id)
    .fetch_one(pool)
    .await?;
    assert_eq!(states, 2);
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn concurrent_expiry_fences_renewal_and_save_after_shard_lock_contention()
-> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    schema::install(pool).await?;
    let run_id = run(pool, "run-lock").await?;
    let lease = super::lease(pool, run_id, "owner-a").await?;
    let shard_id = lease.shard;
    let inbox_id = pending(pool, run_id).await?;
    let blocker = lock_and_expire_shard(pool, shard_id).await?;
    let gate = Arc::new(Barrier::new(3));
    let renew_pool = pool.clone();
    let renew_gate = Arc::clone(&gate);
    let renew_lease = lease_copy(&lease);
    let renewal = tokio::spawn(async move {
        renew_gate.wait().await;
        shard::renew(
            &renew_pool,
            &ShardLease {
                shard: renew_lease.shard,
                lease_no: renew_lease.lease_no,
                owner: renew_lease.owner.clone(),
            },
            30_000,
        )
        .await
    });
    let save_pool = pool.clone();
    let save_gate = Arc::clone(&gate);
    let save_lease = lease_copy(&lease);
    let save = tokio::spawn(async move {
        save_gate.wait().await;
        turn::save(
            &save_pool,
            &save_lease,
            &Save {
                applied: vec![inbox_id],
                records: vec![Record {
                    origin: "host".into(),
                    body: "{\"stale\":true}".into(),
                }],
                ..Save::default()
            },
        )
        .await
    });
    gate.wait().await;
    blocker.commit().await?;
    assert!(
        !renewal
            .await
            .map_err(|e| sqlx::Error::Protocol(e.to_string().into()))??
    );
    assert!(
        !save
            .await
            .map_err(|e| sqlx::Error::Protocol(e.to_string().into()))??
    );
    let records: i64 = sqlx::query_scalar("SELECT count(*) FROM flow.record WHERE run_id = $1")
        .bind(run_id)
        .fetch_one(pool)
        .await?;
    assert_eq!(records, 0);
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn concurrent_expiry_fences_step_renewal_and_completion_after_shard_lock_contention()
-> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    schema::install(pool).await?;
    let run_id = run(pool, "step-lock").await?;
    let shard_id = run_shard(pool, run_id).await?;
    let firing = 41;
    sqlx::query("INSERT INTO flow.step (run_id, shard, execution, firing, attempt, queue, machine, repeat, body) VALUES ($1, $2, 0, $3, 0, 'cpu', 'machine-a', 'safe', $4)")
        .bind(run_id).bind(shard_id).bind(firing).bind(super::pack("{\"work\":true}"))
        .execute(pool).await?;
    let claim = steps::claim(pool, "cpu", "machine-a", "worker-a", 30_000)
        .await?
        .ok_or(sqlx::Error::RowNotFound)?;
    let blocker = lock_and_expire_step(pool, shard_id, &claim.key).await?;
    let gate = Arc::new(Barrier::new(3));
    let renew_pool = pool.clone();
    let renew_gate = Arc::clone(&gate);
    let renew_claim = claim_copy(&claim);
    let renewal = tokio::spawn(async move {
        renew_gate.wait().await;
        steps::renew(&renew_pool, &renew_claim, 30_000).await
    });
    let complete_pool = pool.clone();
    let complete_gate = Arc::clone(&gate);
    let complete_claim = claim_copy(&claim);
    let completion = tokio::spawn(async move {
        complete_gate.wait().await;
        steps::complete(&complete_pool, &complete_claim, "{\"stale\":true}").await
    });
    gate.wait().await;
    let mut waiting = false;
    for _ in 0..100 {
        let count: i64 = sqlx::query_scalar("SELECT count(*) FROM pg_locks l JOIN pg_class c ON c.oid = l.relation WHERE c.relname = 'step' AND l.granted = false")
            .fetch_one(pool)
            .await?;
        if count > 0 {
            waiting = true;
            break;
        }
        tokio::task::yield_now().await;
    }
    assert!(waiting);
    blocker.commit().await?;
    assert!(
        renewal
            .await
            .map_err(|e| sqlx::Error::Protocol(e.to_string().into()))??
            .is_none()
    );
    assert!(
        !completion
            .await
            .map_err(|e| sqlx::Error::Protocol(e.to_string().into()))??
    );
    let inbox_count: i64 = sqlx::query_scalar("SELECT count(*) FROM flow.inbox WHERE run_id = $1")
        .bind(run_id)
        .fetch_one(pool)
        .await?;
    assert_eq!(inbox_count, 1);
    let row = sqlx::query("SELECT state, claimed_by, claim_no FROM flow.step WHERE run_id = $1 AND execution = 0 AND firing = $2 AND attempt = 0").bind(run_id).bind(firing).fetch_one(pool).await?;
    assert_eq!(row.try_get::<String, _>("state")?, "running");
    assert_eq!(
        row.try_get::<Option<String>, _>("claimed_by")?.as_deref(),
        Some("worker-a")
    );
    assert_eq!(row.try_get::<i64, _>("claim_no")?, claim.claim_no);
    Ok(())
}
