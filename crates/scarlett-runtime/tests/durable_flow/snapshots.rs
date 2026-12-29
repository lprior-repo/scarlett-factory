use scarlett_runtime::flow::store::{
    runs, snapshots as snapshot_store, turn,
    types::{Lease, Record, Save},
};
use sqlx::{PgPool, Row};
use uuid::Uuid;

async fn started(pool: &PgPool, key: &str) -> Result<Uuid, sqlx::Error> {
    runs::start(pool, "snapshot", key, "{}", 1, "{}", None).await
}

async fn claimed(pool: &PgPool, run_id: Uuid, owner: &str) -> Result<Lease, sqlx::Error> {
    super::lease(pool, run_id, owner).await
}

async fn snapshot(
    pool: &PgPool,
    run_id: Uuid,
) -> Result<Option<(i32, i64, i64, Vec<u8>, Vec<u8>)>, sqlx::Error> {
    let row = sqlx::query(
        "SELECT execution, next_seq, log_bytes, state, checksum FROM flow.snapshot WHERE run_id = $1",
    )
    .bind(run_id)
    .fetch_optional(pool)
    .await?;
    row.map(|row| {
        Ok((
            row.try_get("execution")?,
            row.try_get("next_seq")?,
            row.try_get("log_bytes")?,
            row.try_get("state")?,
            row.try_get("checksum")?,
        ))
    })
    .transpose()
}

async fn save_snapshot(pool: &PgPool, lease: &Lease, state: &[u8]) -> Result<bool, sqlx::Error> {
    let records = (0..500)
        .map(|_| Record {
            origin: "engine".into(),
            body: "{}".into(),
        })
        .collect();
    turn::save(
        pool,
        lease,
        &Save {
            records,
            snapshot: Some(state.to_vec()),
            ..Save::default()
        },
    )
    .await
}

#[tokio::test]
#[ignore]
async fn snapshot_is_saved_at_record_count_threshold() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let run_id = started(pool, "count-threshold").await?;
    let lease = claimed(pool, run_id, "snapshot-count").await?;
    let records = (0..500)
        .map(|_| Record {
            origin: "engine".into(),
            body: "{}".into(),
        })
        .collect();
    assert!(
        turn::save(
            pool,
            &lease,
            &Save {
                records,
                snapshot: Some(b"count-state".to_vec()),
                ..Save::default()
            },
        )
        .await?
    );
    let stored = snapshot(pool, run_id)
        .await?
        .expect("500 records should persist a snapshot");
    let bytes: i64 = sqlx::query_scalar(
        "SELECT COALESCE(SUM(octet_length(body)), 0) FROM flow.record WHERE run_id = $1",
    )
    .bind(run_id)
    .fetch_one(pool)
    .await?;
    assert_eq!(
        (stored.0, stored.1, stored.2, stored.3.as_slice()),
        (0, 500, bytes, b"count-state".as_slice())
    );
    Ok(())
}

#[tokio::test]
#[ignore]
async fn snapshot_is_saved_at_log_byte_threshold() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let run_id = started(pool, "byte-threshold").await?;
    let lease = claimed(pool, run_id, "snapshot-bytes").await?;
    let body = format!("\"{}\"", "x".repeat(256 * 1024 - 2));
    let records = (0..16)
        .map(|_| Record {
            origin: "engine".into(),
            body: body.clone(),
        })
        .collect();
    assert!(
        turn::save(
            pool,
            &lease,
            &Save {
                records,
                snapshot: Some(b"byte-state".to_vec()),
                ..Save::default()
            },
        )
        .await?
    );
    let stored = snapshot(pool, run_id)
        .await?
        .expect("4 MiB should persist a snapshot");
    let bytes: i64 = sqlx::query_scalar(
        "SELECT COALESCE(SUM(octet_length(body)), 0) FROM flow.record WHERE run_id = $1",
    )
    .bind(run_id)
    .fetch_one(pool)
    .await?;
    assert!(bytes > 4 * 1024 * 1024);
    assert_eq!(
        (stored.1, stored.2, stored.3.as_slice()),
        (16, bytes, b"byte-state".as_slice())
    );
    Ok(())
}

#[tokio::test]
#[ignore]
async fn snapshots_reject_stale_lease_and_engine_version() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let run_id = started(pool, "stale-lease").await?;
    let lease = claimed(pool, run_id, "snapshot-stale").await?;
    super::expire(pool, lease.shard).await?;
    assert!(!save_snapshot(pool, &lease, b"stale-lease-state").await?);
    assert!(snapshot(pool, run_id).await?.is_none());

    let run_id = started(pool, "stale-version").await?;
    let lease = claimed(pool, run_id, "snapshot-version").await?;
    sqlx::query("UPDATE flow.run SET engine_version = engine_version + 1 WHERE run_id = $1")
        .bind(run_id)
        .execute(pool)
        .await?;
    assert!(!save_snapshot(pool, &lease, b"stale-version-state").await?);
    assert!(snapshot(pool, run_id).await?.is_none());
    Ok(())
}

#[tokio::test]
#[ignore]
async fn snapshot_checksum_corruption_and_deleted_snapshot_are_detected_or_absent()
-> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let run_id = started(pool, "corrupt-state").await?;
    let lease = claimed(pool, run_id, "snapshot-corrupt").await?;
    assert!(save_snapshot(pool, &lease, b"valid-state").await?);
    let original = snapshot(pool, run_id)
        .await?
        .expect("cadence should persist a snapshot");
    sqlx::query("UPDATE flow.snapshot SET state = $2 WHERE run_id = $1")
        .bind(run_id)
        .bind(b"corrupt-state".as_slice())
        .execute(pool)
        .await?;
    let corrupted = snapshot(pool, run_id)
        .await?
        .expect("snapshot row should remain");
    assert_eq!(corrupted.4, original.4);
    assert_ne!(corrupted.3, original.3);
    let current = super::lease(pool, run_id, "snapshot-corrupt").await?;
    assert!(snapshot_store::load(pool, &current).await?.is_none());
    sqlx::query("DELETE FROM flow.snapshot WHERE run_id = $1")
        .bind(run_id)
        .execute(pool)
        .await?;
    assert!(snapshot(pool, run_id).await?.is_none());
    Ok(())
}

#[tokio::test]
#[ignore]
async fn incremental_snapshot_keeps_state_bytes_and_covers_exact_tail() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let run_id = started(pool, "incremental-tail").await?;
    let lease = claimed(pool, run_id, "snapshot-tail").await?;
    let initial = b"{ \"state\": [1, 2.00], \"space\": \"kept\" }";
    assert!(save_snapshot(pool, &lease, initial).await?);
    let first = snapshot(pool, run_id)
        .await?
        .expect("initial snapshot should exist");
    assert_eq!(first.3, initial);
    let current = claimed(pool, run_id, "snapshot-tail").await?;
    let loaded = snapshot_store::load(pool, &current)
        .await?
        .expect("valid snapshot should load");
    assert_eq!(loaded.next_seq, first.1);
    assert_eq!(loaded.state, initial);

    let next_lease = claimed(pool, run_id, "snapshot-tail").await?;
    let tail = "{ \"tail\": 3.1400, \"order\": [\"b\", \"a\"] }";
    assert!(
        turn::save(
            pool,
            &next_lease,
            &Save {
                records: vec![Record {
                    origin: "engine".into(),
                    body: tail.into()
                }],
                ..Save::default()
            },
        )
        .await?
    );
    let unchanged = snapshot(pool, run_id)
        .await?
        .expect("snapshot should remain available");
    assert_eq!(unchanged, first);
    let stored_tail: Vec<u8> = sqlx::query_scalar(
        "SELECT body FROM flow.record WHERE run_id = $1 AND execution = 0 AND first_seq = 500",
    )
    .bind(run_id)
    .fetch_one(pool)
    .await?;
    let decoded = scarlett_runtime::flow::store::codec::decode(&stored_tail)?;
    assert_eq!(
        decoded,
        vec![Record {
            origin: "engine".into(),
            body: tail.into()
        }]
    );
    let final_lease = claimed(pool, run_id, "snapshot-tail").await?;
    assert_eq!(final_lease.next_seq, 501);
    Ok(())
}
