use std::time::Duration;

use scarlett_runtime::flow::store::{
    shard, steps, turn,
    types::{Record, Repeat, Save, ShardLease, StepClaim, StepKey, Timer},
};
use sqlx::PgPool;
use tokio::sync::Barrier;
use uuid::Uuid;

#[tokio::test]
#[ignore]
async fn timer_save_waits_on_run_before_touching_step() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let run_id = crate::seed_run(
        pool,
        "controls-timer-lock",
        "timer-lock",
        "{}",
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
        "INSERT INTO flow.step (run_id, execution, firing, attempt, shard, queue, repeat, body, state) VALUES ($1, 0, 9, 1, $2, 'cpu', 'safe', $3, 'queued')",
    ).bind(run_id).bind(shard).bind(b"{\"before\":true}".as_slice()).execute(pool).await?;
    let lease = super::lease(pool, run_id, "timer-lock-owner").await?;
    let pending: Vec<i64> = sqlx::query_scalar(
        "SELECT inbox_id FROM flow.inbox WHERE run_id = $1 AND applied_at IS NULL ORDER BY inbox_id",
    ).bind(run_id).fetch_all(pool).await?;
    let mut save = Save::default();
    save.applied = pending;
    save.records.push(Record {
        origin: "engine".to_owned(),
        body: "{\"event\":\"timer-save\"}".to_owned(),
    });
    save.timers.push(Timer {
        firing: 9,
        attempt: 1,
        kind: "timeout".to_owned(),
        delay_ms: 60_000,
    });
    let mut run_lock = pool.begin().await?;
    sqlx::query("SELECT run_id FROM flow.run WHERE run_id = $1 FOR NO KEY UPDATE")
        .bind(run_id)
        .execute(&mut *run_lock)
        .await?;
    let holder: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut *run_lock)
        .await?;
    let save_future = turn::save(pool, &lease, &save);
    tokio::pin!(save_future);
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let blocked: bool = sqlx::query_scalar(
                "SELECT EXISTS (SELECT 1 FROM pg_stat_activity a WHERE a.pid <> pg_backend_pid() AND $1 = ANY(pg_blocking_pids(a.pid)))",
            ).bind(holder).fetch_one(pool).await?;
            if blocked { return Ok::<_, sqlx::Error>(()); }
            tokio::select! {
                result = &mut save_future => {
                    result?;
                    return Err(sqlx::Error::Protocol("timer save completed while run lock was held".into()));
                }
                _ = tokio::task::yield_now() => {}
            }
        }
    }).await.map_err(|_| sqlx::Error::Protocol("timer save did not block on run".into()))??;
    let mut probe = pool.acquire().await?;
    sqlx::query(
        "SELECT run_id FROM flow.step WHERE run_id = $1 AND execution = 0 AND firing = 9 AND attempt = 1 FOR NO KEY UPDATE NOWAIT",
    ).bind(run_id).fetch_one(&mut *probe).await?;
    drop(probe);
    run_lock.commit().await?;
    assert!(save_future.await?);
    let persisted: (i64, String, i64, i64, Vec<u8>, String, i64) = sqlx::query_as(
        "SELECT r.next_seq, r.status, (SELECT count(*) FROM flow.record WHERE run_id = r.run_id), (SELECT count(*) FROM flow.timer WHERE run_id = r.run_id), (SELECT body FROM flow.record WHERE run_id = r.run_id ORDER BY first_seq LIMIT 1), (SELECT state FROM flow.step WHERE run_id = r.run_id AND execution = 0 AND firing = 9 AND attempt = 1), (SELECT count(*) FROM flow.step WHERE run_id = r.run_id) FROM flow.run r WHERE r.run_id = $1",
    ).bind(run_id).fetch_one(pool).await?;
    assert_eq!(persisted.0, 1);
    assert_eq!(persisted.1, "running");
    assert_eq!(persisted.2, 1);
    assert_eq!(persisted.3, 1);
    let records = scarlett_runtime::flow::store::codec::decode(&persisted.4)?;
    assert_eq!(
        records,
        vec![Record {
            origin: "engine".to_owned(),
            body: "{\"event\":\"timer-save\"}".to_owned()
        }]
    );
    assert_eq!(persisted.5, "queued");
    assert_eq!(persisted.6, 1);
    Ok(())
}

async fn run_fixture(pool: &PgPool) -> Result<(Uuid, i16), sqlx::Error> {
    let run_id = Uuid::new_v4();
    let project = format!("controls-{run_id}");
    let shard = shard::provision(pool, 1).await?[shard::for_project(&project) as usize];
    let digest = [run_id.as_bytes()[0]; 32];
    sqlx::query("INSERT INTO flow.graph (digest, source, body) VALUES ($1, $2, $3)")
        .bind(digest.as_slice())
        .bind("{}")
        .bind(b"{}".as_slice())
        .execute(pool)
        .await?;
    sqlx::query("INSERT INTO flow.run (run_id, shard, project_id, start_key, graph_digest, engine_version) VALUES ($1, $2, $3, 'start', $4, 1)").bind(run_id).bind(shard).bind(&project).bind(digest.as_slice()).execute(pool).await?;
    sqlx::query("INSERT INTO flow.budget (project_id, ceiling, reserved) VALUES ($1, 1, 0) ON CONFLICT (project_id) DO UPDATE SET ceiling = EXCLUDED.ceiling")
        .bind(project)
        .execute(pool)
        .await?;
    Ok((run_id, shard))
}

#[tokio::test]
#[ignore]
async fn negative_control_shard_owner_fence_removed_allows_old_owner_write()
-> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let (_, shard) = run_fixture(pool).await?;
    sqlx::query("UPDATE flow.shard SET lease_no = 2, lease_owner = 'new-owner', lease_until = clock_timestamp() + interval '1 minute' WHERE shard = $1").bind(shard).execute(pool).await?;
    let old_write = sqlx::query(
        "UPDATE flow.shard SET lease_no = lease_no + 1, lease_owner = 'old-owner' WHERE shard = $1",
    )
    .bind(shard)
    .execute(pool)
    .await?;
    let owner =
        sqlx::query_scalar::<_, String>("SELECT lease_owner FROM flow.shard WHERE shard = $1")
            .bind(shard)
            .fetch_one(pool)
            .await?;
    assert_eq!(old_write.rows_affected(), 1);
    assert_eq!(owner, "old-owner");
    let lease = ShardLease {
        shard,
        lease_no: 1,
        owner: "old-owner".into(),
    };
    let mut tx = pool.begin().await?;
    assert!(!shard::fence(&mut tx, &lease).await?);
    tx.rollback().await?;
    let unchanged =
        sqlx::query_scalar::<_, String>("SELECT lease_owner FROM flow.shard WHERE shard = $1")
            .bind(shard)
            .fetch_one(pool)
            .await?;
    assert_eq!(unchanged, "old-owner");
    Ok(())
}

#[tokio::test]
#[ignore]
async fn negative_control_duplicate_local_dispatch_runs_twice() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let mut tx = pool.begin().await?;
    sqlx::query("CREATE TEMP TABLE local_dispatch AS SELECT run_id, execution, firing, attempt FROM flow.step WITH NO DATA").execute(&mut *tx).await?;
    sqlx::query("ALTER TABLE local_dispatch DROP CONSTRAINT IF EXISTS local_dispatch_pkey")
        .execute(&mut *tx)
        .await?;
    let run_id = Uuid::new_v4();
    for _ in 0..2 {
        sqlx::query("INSERT INTO local_dispatch VALUES ($1, 0, 7, 0)")
            .bind(run_id)
            .execute(&mut *tx)
            .await?;
    }
    let count = sqlx::query_scalar::<_, i64>(
        "SELECT count(*) FROM local_dispatch WHERE run_id = $1 AND firing = 7",
    )
    .bind(run_id)
    .fetch_one(&mut *tx)
    .await?;
    assert_eq!(count, 2);
    tx.rollback().await?;
    Ok(())
}

#[tokio::test]
#[ignore]
async fn negative_control_missing_claim_fence_accepts_stale_local_result() -> Result<(), sqlx::Error>
{
    let db = super::fixture().await?;
    let pool = &db.pool;
    let (run_id, shard) = run_fixture(pool).await?;
    sqlx::query("INSERT INTO flow.step (run_id, execution, firing, attempt, shard, queue, repeat, body, state, local_lease, claim_no, claimed_by) VALUES ($1, 0, 11, 0, $2, 'cpu', 'safe', $3, 'running', 4, 9, 'worker-a')").bind(run_id).bind(shard).bind(b"{}".as_slice()).execute(pool).await?;
    sqlx::query("UPDATE flow.step SET local_lease = 5, claim_no = 10, claimed_by = 'worker-b' WHERE run_id = $1 AND firing = 11").bind(run_id).execute(pool).await?;
    let fenced = sqlx::query("UPDATE flow.step SET state = 'done' WHERE run_id = $1 AND firing = 11 AND local_lease = 4 AND claim_no = 9 AND claimed_by = 'worker-a'").bind(run_id).execute(pool).await?;
    assert_eq!(fenced.rows_affected(), 0);
    let stale =
        sqlx::query("UPDATE flow.step SET state = 'done' WHERE run_id = $1 AND firing = 11")
            .bind(run_id)
            .execute(pool)
            .await?;
    assert_eq!(stale.rows_affected(), 1);
    let key = StepKey {
        run_id,
        execution: 0,
        firing: 11,
        attempt: 0,
    };
    let claim = StepClaim {
        key,
        claim_no: 9,
        owner: "worker-a".into(),
        body: "{}".into(),
        signal: None,
        repeat: Repeat::Safe,
    };
    let rejected = steps::complete(pool, &claim, "{}").await?;
    assert!(!rejected);
    Ok(())
}

#[tokio::test]
#[ignore]
async fn negative_control_inbox_id_high_water_drops_older_unapplied_row() -> Result<(), sqlx::Error>
{
    let db = super::fixture().await?;
    let pool = &db.pool;
    let (run_id, shard) = run_fixture(pool).await?;
    let mut old = pool.begin().await?;
    let old_id = sqlx::query_scalar::<_, i64>("INSERT INTO flow.inbox (shard, run_id, dedupe_key, body) VALUES ($1, $2, 'old', $3) RETURNING inbox_id").bind(shard).bind(run_id).bind(b"{}".as_slice()).fetch_one(&mut *old).await?;
    let mut high_tx = pool.begin().await?;
    let high_id = sqlx::query_scalar::<_, i64>("INSERT INTO flow.inbox (shard, run_id, dedupe_key, body) VALUES ($1, $2, 'high', $3) RETURNING inbox_id").bind(shard).bind(run_id).bind(b"{}".as_slice()).fetch_one(&mut *high_tx).await?;
    high_tx.commit().await?;
    let high = high_id;
    sqlx::query("UPDATE flow.inbox SET applied_at = clock_timestamp() WHERE inbox_id = $1")
        .bind(high)
        .execute(pool)
        .await?;
    old.commit().await?;
    let missed = sqlx::query_scalar::<_, i64>("SELECT count(*) FROM flow.inbox WHERE run_id = $1 AND applied_at IS NULL AND inbox_id > $2").bind(run_id).bind(high).fetch_one(pool).await?;
    let old_pending = sqlx::query_scalar::<_, i64>(
        "SELECT count(*) FROM flow.inbox WHERE inbox_id = $1 AND applied_at IS NULL",
    )
    .bind(old_id)
    .fetch_one(pool)
    .await?;
    let pending = sqlx::query_scalar::<_, i64>(
        "SELECT count(*) FROM flow.inbox WHERE run_id = $1 AND applied_at IS NULL",
    )
    .bind(run_id)
    .fetch_one(pool)
    .await?;
    assert_eq!(missed, 0);
    assert_eq!(old_pending, 1);
    assert_eq!(pending, 1);
    Ok(())
}

#[tokio::test]
#[ignore]
async fn negative_control_never_step_treated_as_safe_runs_twice() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let (run_id, shard) = run_fixture(pool).await?;
    sqlx::query("INSERT INTO flow.step (run_id, execution, firing, attempt, shard, queue, repeat, body, state, claim_no, claimed_by) VALUES ($1, 0, 13, 0, $2, 'cpu', 'never', $3, 'running', 1, 'worker-a')").bind(run_id).bind(shard).bind(b"{}".as_slice()).execute(pool).await?;
    sqlx::query("UPDATE flow.step SET state = 'queued', claimed_by = NULL WHERE run_id = $1 AND firing = 13").bind(run_id).execute(pool).await?;
    let claim = sqlx::query("UPDATE flow.step SET state = 'running', claim_no = claim_no + 1, claimed_by = 'worker-b' WHERE run_id = $1 AND firing = 13 AND state = 'queued'").bind(run_id).execute(pool).await?;
    assert_eq!(claim.rows_affected(), 1);
    Ok(())
}

#[tokio::test]
#[ignore]
async fn negative_control_unenforced_spending_overspends_budget() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let (run_id, _) = run_fixture(pool).await?;
    let project = format!("controls-{run_id}");
    sqlx::query("UPDATE flow.budget SET reserved = reserved + 1 WHERE project_id = $1")
        .bind(&project)
        .execute(pool)
        .await?;
    let second =
        sqlx::query("UPDATE flow.budget SET reserved = reserved + 1 WHERE project_id = $1")
            .bind(&project)
            .execute(pool)
            .await;
    let violation = second.err().and_then(|error| match error {
        sqlx::Error::Database(database) if database.code().as_deref() == Some("23514") => Some(()),
        _ => None,
    });
    assert!(violation.is_some());
    Ok(())
}

#[tokio::test]
#[ignore]
async fn negative_control_reversed_lock_order_deadlocks() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = db.pool.clone();
    let (run_id, shard) = run_fixture(&pool).await?;
    let barrier = std::sync::Arc::new(Barrier::new(2));
    let left_pool = pool.clone();
    let left_barrier = barrier.clone();
    let left = tokio::spawn(async move {
        let mut tx = left_pool.begin().await?;
        sqlx::query("SELECT shard FROM flow.shard WHERE shard = $1 FOR UPDATE")
            .bind(shard)
            .execute(&mut *tx)
            .await?;
        left_barrier.wait().await;
        sqlx::query("SELECT run_id FROM flow.run WHERE run_id = $1 FOR UPDATE")
            .bind(run_id)
            .execute(&mut *tx)
            .await
    });
    let right_pool = pool.clone();
    let right = tokio::spawn(async move {
        let mut tx = right_pool.begin().await?;
        sqlx::query("SELECT run_id FROM flow.run WHERE run_id = $1 FOR UPDATE")
            .bind(run_id)
            .execute(&mut *tx)
            .await?;
        barrier.wait().await;
        sqlx::query("SELECT shard FROM flow.shard WHERE shard = $1 FOR UPDATE")
            .bind(shard)
            .execute(&mut *tx)
            .await
    });
    let joined = tokio::time::timeout(Duration::from_secs(6), async { (left.await, right.await) })
        .await
        .map_err(|_| sqlx::Error::Protocol("deadlock bound exceeded".into()))?;
    let left = joined
        .0
        .map_err(|error| sqlx::Error::Protocol(error.to_string().into()))?;
    let right = joined
        .1
        .map_err(|error| sqlx::Error::Protocol(error.to_string().into()))?;
    let mut ok = 0;
    let mut deadlock = 0;
    for result in [left, right] {
        match result {
            Ok(_) => ok += 1,
            Err(sqlx::Error::Database(error)) if error.code().as_deref() == Some("40P01") => {
                deadlock += 1
            }
            Err(error) => {
                return Err(sqlx::Error::Protocol(
                    format!("unexpected lock error: {error}").into(),
                ));
            }
        }
    }
    assert_eq!(ok, 1);
    assert_eq!(deadlock, 1);
    Ok(())
}
