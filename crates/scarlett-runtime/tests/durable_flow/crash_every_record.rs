use scarlett_runtime::flow::store::types::{Lease, Record, Save, ShardLease};
use scarlett_runtime::flow::store::{history, recovery, runs, shard, turn};
use sqlx::PgPool;
use uuid::Uuid;

async fn start(pool: &PgPool, key: &str) -> Result<Uuid, sqlx::Error> {
    crate::seed_run(pool, "crash-every-record", key, "{}", 1, "{}", None).await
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

async fn save_records(
    pool: &PgPool,
    shard_lease: &ShardLease,
    run_id: Uuid,
    records: Vec<Record>,
    snapshot: Option<Vec<u8>>,
) -> Result<Lease, sqlx::Error> {
    let lease = runs::view(pool, shard_lease, run_id)
        .await?
        .ok_or_else(|| sqlx::Error::Protocol("run lease unavailable".into()))?;
    assert!(turn::save(
        pool,
        &lease,
        &Save {
            records,
            snapshot,
            ..Save::default()
        }
    )
    .await?);
    runs::view(pool, shard_lease, run_id)
        .await?
        .ok_or_else(|| sqlx::Error::Protocol("run lease unavailable after save".into()))
}

fn records(prefix: &str, count: usize) -> Vec<Record> {
    (0..count)
        .map(|index| Record {
            origin: "engine".to_owned(),
            body: format!(r#"{{"kind":"{prefix}","index":{index}}}"#),
        })
        .collect()
}

/// Drop the shard lease so the next owner must recover from durable state.
async fn crash(pool: &PgPool, run_id: Uuid) -> Result<ShardLease, sqlx::Error> {
    let shard_id: i16 = sqlx::query_scalar("SELECT shard FROM flow.run WHERE run_id = $1")
        .bind(run_id)
        .fetch_one(pool)
        .await?;
    super::expire(pool, shard_id).await?;
    claim_shard(pool, run_id, "recovery-owner").await
}

async fn log_resume(pool: &PgPool, shard_lease: &ShardLease, run_id: Uuid) -> Result<Vec<Record>, sqlx::Error> {
    let lease = runs::view(pool, shard_lease, run_id)
        .await?
        .ok_or_else(|| sqlx::Error::Protocol("run lease unavailable".into()))?;
    Ok(history::load(pool, &lease).await?.1)
}

async fn snapshot_resume(pool: &PgPool, shard_lease: &ShardLease, run_id: Uuid) -> Result<recovery::Cold, sqlx::Error> {
    let lease = runs::view(pool, shard_lease, run_id)
        .await?
        .ok_or_else(|| sqlx::Error::Protocol("run lease unavailable".into()))?;
    recovery::load(pool, &lease).await
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn crash_at_every_record_of_small_log() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    for cut in 1..=7usize {
        let run_id = start(pool, &format!("small-cut-{cut}")).await?;
        let shard_lease = claim_shard(pool, run_id, "writer").await?;
        save_records(pool, &shard_lease, run_id, records("small", cut), None).await?;
        let expected = records("small", cut);
        let recovered = crash(pool, run_id).await?;
        let log = log_resume(pool, &recovered, run_id).await?;
        let cold = snapshot_resume(pool, &recovered, run_id).await?;
        assert_eq!(log, expected, "log-resume mismatch at cut {cut}");
        assert_eq!(cold.next_seq, 0, "snapshot-resume should replay from genesis at cut {cut}");
        assert!(cold.snapshot.is_none(), "no snapshot expected below cadence at cut {cut}");
        assert_eq!(cold.tail, expected, "snapshot-resume mismatch at cut {cut}");
        assert_eq!(log, cold.tail, "log-resume and snapshot-resume diverge at cut {cut}");
        super::expire(pool, recovered.shard).await?;
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn crash_at_every_record_after_snapshot_frontier() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    for cut in 500..=506usize {
        let run_id = start(pool, &format!("frontier-cut-{cut}")).await?;
        let shard_lease = claim_shard(pool, run_id, "writer").await?;
        save_records(pool, &shard_lease, run_id, records("prefix", 500), Some(b"frontier-state".to_vec())).await?;
        let tail = records("tail", cut - 500);
        if !tail.is_empty() {
            save_records(pool, &shard_lease, run_id, tail, None).await?;
        }
        let recovered = crash(pool, run_id).await?;
        let expected_prefix = records("prefix", 500);
        let expected_tail = records("tail", cut - 500);
        let mut expected = records("prefix", 500);
        expected.extend(records("tail", cut - 500));
        let log = log_resume(pool, &recovered, run_id).await?;
        let cold = snapshot_resume(pool, &recovered, run_id).await?;
        assert_eq!(log, expected, "log-resume mismatch at cut {cut}");
        assert_eq!(cold.snapshot.as_deref(), Some(b"frontier-state".as_slice()), "snapshot-resume should use snapshot at cut {cut}");
        assert_eq!(cold.next_seq, 500, "snapshot-resume should resume at frontier at cut {cut}");
        assert_eq!(cold.tail, expected_tail, "snapshot-resume tail mismatch at cut {cut}");
        let mut reconstructed = expected_prefix;
        reconstructed.extend(cold.tail);
        assert_eq!(log, reconstructed, "log-resume and snapshot-resume diverge at cut {cut}");
        super::expire(pool, recovered.shard).await?;
    }
    Ok(())
}
