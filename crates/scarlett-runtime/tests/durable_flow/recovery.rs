use scarlett_runtime::flow::store::types::{Lease, Record, Save, ShardLease};
use scarlett_runtime::flow::store::{history, recovery, runs, shard, snapshots, turn};
use sqlx::{PgPool, Row};
use uuid::Uuid;

async fn start(pool: &PgPool, key: &str) -> Result<Uuid, sqlx::Error> {
    crate::seed_run(pool, "recovery", key, "{}", 1, "{}", None).await
}

fn records(prefix: &str, count: usize) -> Vec<Record> {
    (0..count)
        .map(|index| Record {
            origin: "engine".to_owned(),
            body: format!(r#"{{"kind":"{prefix}","index":{index}}}"#),
        })
        .collect()
}

async fn claim(pool: &PgPool, run_id: Uuid, owner: &str) -> Result<ShardLease, sqlx::Error> {
    let shard_id: i16 = sqlx::query_scalar("SELECT shard FROM flow.run WHERE run_id = $1")
        .bind(run_id)
        .fetch_one(pool)
        .await?;
    shard::claim(pool, shard_id, owner, &[1], 30_000)
        .await?
        .ok_or_else(|| sqlx::Error::Protocol("shard claim unavailable".into()))
}

async fn save(
    pool: &PgPool,
    shard_lease: &ShardLease,
    run_id: Uuid,
    records: Vec<Record>,
    snapshot: Option<Vec<u8>>,
) -> Result<Lease, sqlx::Error> {
    let lease = runs::view(pool, shard_lease, run_id)
        .await?
        .ok_or_else(|| sqlx::Error::Protocol("run lease unavailable".into()))?;
    assert!(
        turn::save(
            pool,
            &lease,
            &Save {
                records,
                snapshot,
                ..Save::default()
            }
        )
        .await?
    );
    runs::view(pool, shard_lease, run_id)
        .await?
        .ok_or_else(|| sqlx::Error::Protocol("run lease unavailable after save".into()))
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn cold_load_uses_valid_snapshot_and_replays_exact_tail() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let run_id = start(pool, "valid-tail").await?;
    let shard_lease = claim(pool, run_id, "writer").await?;
    save(
        pool,
        &shard_lease,
        run_id,
        records("prefix", 500),
        Some(b"state-500".to_vec()),
    )
    .await?;
    let lease = save(pool, &shard_lease, run_id, records("tail", 3), None).await?;

    let snapshot = snapshots::load(pool, &lease)
        .await?
        .expect("valid snapshot");
    assert_eq!(snapshot.next_seq, 500);
    assert_eq!(snapshot.state, b"state-500");
    let tail = history::tail(pool, &lease, snapshot.next_seq).await?;
    assert_eq!(tail, records("tail", 3));
    let (graph, full) = history::load(pool, &lease).await?;
    assert_eq!(graph, "{}");
    let mut expected = records("prefix", 500);
    expected.extend(records("tail", 3));
    assert_eq!(full, expected);

    sqlx::query("UPDATE flow.run SET log_bytes = log_bytes + 1 WHERE run_id = $1")
        .bind(run_id)
        .execute(pool)
        .await?;
    assert!(recovery::load(pool, &lease).await.is_err());
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn cold_load_rejects_middle_record_gap_at_snapshot_frontier() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let run_id = start(pool, "middle-record-gap").await?;
    let shard_lease = claim(pool, run_id, "gap-writer").await?;
    save(pool, &shard_lease, run_id, records("first", 250), None).await?;
    save(
        pool,
        &shard_lease,
        run_id,
        records("second", 250),
        Some(b"gap-state".to_vec()),
    )
    .await?;
    let lease = save(pool, &shard_lease, run_id, records("tail", 2), None).await?;
    let snapshot = snapshots::load(pool, &lease)
        .await?
        .expect("frontier snapshot");
    assert_eq!(snapshot.next_seq, 500);
    let rows = sqlx::query_scalar::<_, i64>(
        "SELECT count(*) FROM flow.record WHERE run_id = $1 AND execution = $2",
    )
    .bind(run_id)
    .bind(lease.execution)
    .fetch_one(pool)
    .await?;
    assert!(rows >= 2);
    assert!(recovery::load(pool, &lease).await.is_ok());

    sqlx::query(
        "DELETE FROM flow.record
         WHERE run_id = $1 AND execution = $2
           AND first_seq > 0 AND first_seq < 500",
    )
    .bind(run_id)
    .bind(lease.execution)
    .execute(pool)
    .await?;
    assert!(recovery::load(pool, &lease).await.is_err());
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn cold_load_rejects_overlapping_snapshot_tail_frontier() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let run_id = start(pool, "overlapping-frontier").await?;
    let shard_lease = claim(pool, run_id, "overlap-writer").await?;
    save(
        pool,
        &shard_lease,
        run_id,
        records("prefix", 500),
        Some(b"frontier-state".to_vec()),
    )
    .await?;
    let lease = save(pool, &shard_lease, run_id, records("tail", 2), None).await?;
    let snapshot = snapshots::load(pool, &lease).await?.expect("snapshot");
    assert_eq!(snapshot.next_seq, 500);
    assert_eq!(
        history::tail(pool, &lease, snapshot.next_seq).await?,
        records("tail", 2)
    );

    sqlx::query(
        "UPDATE flow.record SET count = count + 1
         WHERE run_id = $1 AND execution = $2 AND first_seq = 0",
    )
    .bind(run_id)
    .bind(lease.execution)
    .execute(pool)
    .await?;
    assert!(recovery::load(pool, &lease).await.is_err());
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn cold_load_rejects_invalid_snapshot_version_and_checksum() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let run_id = start(pool, "invalid-snapshot").await?;
    let shard_lease = claim(pool, run_id, "writer").await?;
    let lease = save(
        pool,
        &shard_lease,
        run_id,
        records("version", 500),
        Some(b"state".to_vec()),
    )
    .await?;

    sqlx::query("UPDATE flow.snapshot SET engine_version = 99 WHERE run_id = $1")
        .bind(run_id)
        .execute(pool)
        .await?;
    assert!(snapshots::load(pool, &lease).await?.is_none());
    let (_, records_after_version) = history::load(pool, &lease).await?;
    assert_eq!(records_after_version, records("version", 500));

    sqlx::query("UPDATE flow.snapshot SET engine_version = 1, checksum = decode(repeat('00', 32), 'hex') WHERE run_id = $1")
        .bind(run_id)
        .execute(pool)
        .await?;
    assert!(snapshots::load(pool, &lease).await?.is_none());
    let (_, records_after_checksum) = history::load(pool, &lease).await?;
    assert_eq!(records_after_checksum, records("version", 500));
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn cold_load_wrong_snapshot_version_replays_all_counted_frames() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let run_id = start(pool, "wrong-version-multiframe").await?;
    let shard_lease = claim(pool, run_id, "version-writer").await?;
    save(
        pool,
        &shard_lease,
        run_id,
        records("first-unique", 500),
        Some(b"stale-state".to_vec()),
    )
    .await?;
    save(
        pool,
        &shard_lease,
        run_id,
        records("middle-unique", 3),
        None,
    )
    .await?;
    let lease = save(pool, &shard_lease, run_id, records("last-unique", 2), None).await?;
    sqlx::query("UPDATE flow.snapshot SET engine_version = 99 WHERE run_id = $1")
        .bind(run_id)
        .execute(pool)
        .await?;
    let cold = recovery::load(pool, &lease).await?;
    assert!(cold.snapshot.is_none());
    assert_eq!(cold.next_seq, 0);
    assert_eq!(cold.tail.len(), 505);
    let mut expected = records("first-unique", 500);
    expected.extend(records("middle-unique", 3));
    expected.extend(records("last-unique", 2));
    assert_eq!(cold.tail.first(), expected.first());
    assert_eq!(cold.tail.last(), expected.last());
    assert_eq!(cold.tail, expected);
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn cold_load_rejects_corrupt_tail_instead_of_using_snapshot() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let run_id = start(pool, "corrupt-tail-stale-snapshot").await?;
    let shard_lease = claim(pool, run_id, "corrupt-writer").await?;
    save(
        pool,
        &shard_lease,
        run_id,
        records("snapshot-prefix", 500),
        Some(b"stale-state".to_vec()),
    )
    .await?;
    let lease = save(pool, &shard_lease, run_id, records("tail", 2), None).await?;
    let snapshot = snapshots::load(pool, &lease).await?.expect("snapshot");
    assert_eq!(snapshot.next_seq, 500);
    sqlx::query("DELETE FROM flow.record WHERE run_id = $1 AND execution = $2 AND first_seq = 500")
        .bind(run_id)
        .bind(lease.execution)
        .execute(pool)
        .await?;
    assert!(recovery::load(pool, &lease).await.is_err());
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn cold_load_handles_partial_and_missing_snapshots() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let partial = start(pool, "partial").await?;
    let partial_shard = claim(pool, partial, "partial-writer").await?;
    let _ = save(
        pool,
        &partial_shard,
        partial,
        records("prefix", 500),
        Some(b"partial-state".to_vec()),
    )
    .await?;
    let partial_lease = save(pool, &partial_shard, partial, records("tail", 2), None).await?;
    let partial_snapshot = snapshots::load(pool, &partial_lease)
        .await?
        .expect("partial snapshot");
    assert_eq!(partial_snapshot.next_seq, 500);
    assert_eq!(
        history::tail(pool, &partial_lease, partial_snapshot.next_seq).await?,
        records("tail", 2)
    );

    let empty = start(pool, "no-snapshot").await?;
    let empty_shard_id: i16 = sqlx::query_scalar("SELECT shard FROM flow.run WHERE run_id = $1")
        .bind(empty)
        .fetch_one(pool)
        .await?;
    let empty_shard = if empty_shard_id == partial_shard.shard {
        partial_shard
    } else {
        claim(pool, empty, "empty-reader").await?
    };
    let empty_lease = runs::view(pool, &empty_shard, empty)
        .await?
        .expect("run lease");
    assert!(snapshots::load(pool, &empty_lease).await?.is_none());
    let (graph, replayed) = history::load(pool, &empty_lease).await?;
    assert_eq!(graph, "{}");
    assert!(replayed.is_empty());

    let row = sqlx::query("SELECT count(*) AS count FROM flow.snapshot WHERE run_id = $1")
        .bind(empty)
        .fetch_one(pool)
        .await?;
    assert_eq!(row.try_get::<i64, _>("count")?, 0);
    assert!(recovery::load(pool, &empty_lease).await.is_ok());

    sqlx::query("UPDATE flow.run SET log_bytes = log_bytes + 1 WHERE run_id = $1")
        .bind(empty)
        .execute(pool)
        .await?;
    assert!(recovery::load(pool, &empty_lease).await.is_err());
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn cold_load_matches_full_history_for_binary_records_and_utf8_frame_boundaries()
-> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let run_id = start(pool, "binary-utf8-boundaries").await?;
    let shard_lease = claim(pool, run_id, "binary-writer").await?;
    let prefix = records("prefix", 500);
    save(
        pool,
        &shard_lease,
        run_id,
        prefix,
        Some(b"binary-prefix-state".to_vec()),
    )
    .await?;
    let tail = vec![
        Record {
            origin: "engine".into(),
            body: format!(r#"{{"kind":"ascii","value":"{}"}}"#, "a".repeat(1021)),
        },
        Record {
            origin: "engine".into(),
            body: format!(r#"{{"kind":"utf8","value":"{}"}}"#, "界".repeat(341)),
        },
        Record {
            origin: "engine".into(),
            body: format!(r#"{{"kind":"mixed","value":"{}"}}"#, "é🙂中".repeat(257)),
        },
        Record {
            origin: "engine".into(),
            body: format!(r#"{{"kind":"large","value":"{}"}}"#, "ß水🚀".repeat(20_000)),
        },
    ];
    let lease = save(pool, &shard_lease, run_id, tail, None).await?;
    let cold = recovery::load(pool, &lease).await?;
    assert_eq!(
        cold.snapshot.as_deref(),
        Some(b"binary-prefix-state".as_slice())
    );
    assert_eq!(cold.next_seq, 500);
    let expected_tail = vec![
        Record {
            origin: "engine".into(),
            body: format!(r#"{{"kind":"ascii","value":"{}"}}"#, "a".repeat(1021)),
        },
        Record {
            origin: "engine".into(),
            body: format!(r#"{{"kind":"utf8","value":"{}"}}"#, "界".repeat(341)),
        },
        Record {
            origin: "engine".into(),
            body: format!(r#"{{"kind":"mixed","value":"{}"}}"#, "é🙂中".repeat(257)),
        },
        Record {
            origin: "engine".into(),
            body: format!(r#"{{"kind":"large","value":"{}"}}"#, "ß水🚀".repeat(20_000)),
        },
    ];
    assert_eq!(cold.tail, expected_tail);
    let (graph, full) = history::load(pool, &lease).await?;
    assert_eq!(graph, "{}");
    let mut expected = records("prefix", 500);
    expected.extend(expected_tail);
    assert_eq!(full, expected);
    Ok(())
}
