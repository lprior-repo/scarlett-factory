use scarlett_runtime::flow::store::types::{Lease, Record, Save, ShardLease};
use scarlett_runtime::flow::store::{history, runs, shard, turn};
use sqlx::PgPool;
use uuid::Uuid;

async fn start(pool: &PgPool, key: &str) -> Result<Uuid, sqlx::Error> {
    crate::seed_run(pool, "storage-faults", key, "{}", 1, "{}", None).await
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

async fn save_records(pool: &PgPool, shard_lease: &ShardLease, run_id: Uuid, records: Vec<Record>, snapshot: Option<Vec<u8>>) -> Result<Lease, sqlx::Error> {
    let lease = runs::view(pool, shard_lease, run_id)
        .await?
        .ok_or_else(|| sqlx::Error::Protocol("run lease unavailable".into()))?;
    assert!(turn::save(pool, &lease, &Save { records, snapshot, ..Save::default() }).await?);
    runs::view(pool, shard_lease, run_id)
        .await?
        .ok_or_else(|| sqlx::Error::Protocol("run lease unavailable after save".into()))
}

fn record(kind: &str, index: usize) -> Record {
    Record {
        origin: "engine".to_owned(),
        body: format!(r#"{{"kind":"{kind}","index":{index}}}"#),
    }
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn lost_ack_record_appears_exactly_once() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let run_id = start(pool, "lost-ack").await?;
    let shard_lease = claim_shard(pool, run_id, "writer").await?;
    save_records(pool, &shard_lease, run_id, vec![record("lost-ack", 0), record("lost-ack", 1)], None).await?;
    let expected = vec![record("lost-ack", 0), record("lost-ack", 1)];
    // Simulate the ack being lost: the shard lease expires before the
    // acknowledgement is observed, so a second writer re-reads the log.
    super::expire(pool, shard_lease.shard).await?;
    let recovered = claim_shard(pool, run_id, "recovery").await?;
    let lease = runs::view(pool, &recovered, run_id).await?.expect("recovered lease");
    let (_, log) = history::load(pool, &lease).await?;
    assert_eq!(log, expected);
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM flow.record WHERE run_id = $1 AND execution = 0 AND first_seq = 0")
        .bind(run_id)
        .fetch_one(pool)
        .await?;
    assert_eq!(count, 1, "lost-ack record must be stored once");
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn stale_lease_write_is_rejected() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let run_id = start(pool, "stale-lease").await?;
    let first = claim_shard(pool, run_id, "writer-a").await?;
    let first_lease = runs::view(pool, &first, run_id).await?.expect("first lease");
    super::expire(pool, first.shard).await?;
    let second = claim_shard(pool, run_id, "writer-b").await?;
    let second_lease = runs::view(pool, &second, run_id).await?.expect("second lease");
    assert!(turn::save(pool, &second_lease, &Save { records: vec![record("winner", 0)], ..Save::default() }).await?);
    assert!(!turn::save(pool, &first_lease, &Save { records: vec![record("stale", 0)], ..Save::default() }).await?);
    let current = runs::view(pool, &second, run_id).await?.expect("current lease");
    let (_, log) = history::load(pool, &current).await?;
    assert_eq!(log, vec![record("winner", 0)]);
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn failed_commit_log_bytes_corruption_is_detected() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let run_id = start(pool, "failed-commit").await?;
    let shard_lease = claim_shard(pool, run_id, "writer").await?;
    let records = (0..500).map(|i| record("prefix", i)).collect();
    save_records(pool, &shard_lease, run_id, records, Some(b"state-500".to_vec())).await?;
    // Simulate a torn commit: the run header advanced but the record
    // table did not, so log_bytes no longer matches the stored bytes.
    sqlx::query("UPDATE flow.run SET log_bytes = log_bytes + 1 WHERE run_id = $1")
        .bind(run_id)
        .execute(pool)
        .await?;
    let lease = runs::view(pool, &shard_lease, run_id).await?.expect("lease");
    assert!(history::load(pool, &lease).await.is_err());
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn duplicate_delivery_of_same_record_is_deduped() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let run_id = start(pool, "duplicate-delivery").await?;
    let shard_lease = claim_shard(pool, run_id, "writer").await?;
    let original_lease = runs::view(pool, &shard_lease, run_id).await?.expect("original lease");
    save_records(pool, &shard_lease, run_id, vec![record("dup", 0)], None).await?;
    let expected = vec![record("dup", 0)];
    // Simulate a duplicate delivery of the same record at first_seq 0.
    assert!(!turn::save(
        pool,
        &original_lease,
        &Save {
            records: vec![record("dup", 0)],
            ..Save::default()
        }
    )
    .await?);
    let lease = runs::view(pool, &shard_lease, run_id).await?.expect("lease");
    let (_, log) = history::load(pool, &lease).await?;
    assert_eq!(log, expected, "duplicate delivery must not duplicate the effect");
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn recorded_effect_never_repeats_after_crash() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let run_id = start(pool, "effect-never-repeats").await?;
    let shard_lease = claim_shard(pool, run_id, "writer").await?;
    save_records(pool, &shard_lease, run_id, vec![record("effect", 0)], None).await?;
    let expected = vec![record("effect", 0)];
    // Crash and re-acquire; the recorded effect must replay from the
    // log exactly once, never as a second physical record.
    super::expire(pool, shard_lease.shard).await?;
    let recovered = claim_shard(pool, run_id, "recovery").await?;
    let lease = runs::view(pool, &recovered, run_id).await?.expect("recovered lease");
    let (_, log) = history::load(pool, &lease).await?;
    assert_eq!(log, expected);
    let frames: i64 = sqlx::query_scalar("SELECT count(*) FROM flow.record WHERE run_id = $1 AND execution = 0")
        .bind(run_id)
        .fetch_one(pool)
        .await?;
    assert_eq!(frames, 1);
    Ok(())
}
