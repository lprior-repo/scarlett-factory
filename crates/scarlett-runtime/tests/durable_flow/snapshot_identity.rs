use scarlett_runtime::flow::store::{
    codec, history, recovery, runs, shard, snapshots, turn,
    types::{Lease, Record, Save},
};
use sqlx::{PgPool, Row};
use uuid::Uuid;

async fn started(pool: &PgPool, key: &str, version: i32) -> Result<Uuid, sqlx::Error> {
    runs::start(pool, "snapshot-identity", key, "{}", version, "{}", None).await
}

async fn save_snapshot(
    pool: &PgPool,
    key: &str,
    owner: &str,
    version: i32,
    state: &[u8],
    body: &str,
) -> Result<Uuid, sqlx::Error> {
    let run_id = started(pool, key, version).await?;
    let lease = super::lease(pool, run_id, owner).await?;
    save_turn(pool, &lease, state, body).await?;
    Ok(run_id)
}

async fn save_turn(
    pool: &PgPool,
    lease: &Lease,
    state: &[u8],
    body: &str,
) -> Result<(), sqlx::Error> {
    let records = (0..500)
        .map(|_| Record {
            origin: "engine".into(),
            body: body.into(),
        })
        .collect();
    assert!(
        turn::save(
            pool,
            lease,
            &Save {
                records,
                snapshot: Some(state.to_vec()),
                ..Save::default()
            },
        )
        .await?
    );
    Ok(())
}

async fn current_lease(pool: &PgPool, run_id: Uuid, owner: &str) -> Result<Lease, sqlx::Error> {
    let lease = super::lease(pool, run_id, owner).await?;
    assert_eq!(lease.run_id, run_id);
    Ok(lease)
}

async fn save_one_record(pool: &PgPool, lease: &Lease, state: &[u8]) -> Result<(), sqlx::Error> {
    assert!(
        turn::save(
            pool,
            lease,
            &Save {
                records: vec![Record {
                    origin: "engine".into(),
                    body: "{\"seq\":500}".into(),
                }],
                snapshot: Some(state.to_vec()),
                ..Save::default()
            },
        )
        .await?
    );
    Ok(())
}

#[tokio::test]
#[ignore]
async fn cold_recovery_rejects_extra_record_at_exact_snapshot_frontier() -> Result<(), sqlx::Error>
{
    let db = super::fixture().await?;
    let pool = &db.pool;
    let run_id = save_snapshot(
        pool,
        "identity-extra-frontier",
        "snapshot-owner",
        1,
        b"exact-state-at-500",
        "{\"seq\":499}",
    )
    .await?;
    let lease = current_lease(pool, run_id, "snapshot-owner").await?;
    assert_eq!(lease.next_seq, 500);
    let valid = recovery::load(pool, &lease).await?;
    assert_eq!(valid.snapshot, Some(b"exact-state-at-500".to_vec()));
    assert_eq!(valid.next_seq, 500);
    assert!(valid.tail.is_empty());
    let body = codec::encode(&[Record {
        origin: "engine".into(),
        body: "{\"seq\":500}".into(),
    }])
    .map_err(|error| sqlx::Error::Protocol(error.to_string()))?;
    sqlx::query("INSERT INTO flow.record (run_id, execution, first_seq, count, body) VALUES ($1, $2, $3, $4, $5)")
        .bind(run_id).bind(lease.execution).bind(lease.next_seq).bind(1_i32).bind(body).execute(pool).await?;
    let stored_next_seq: i64 =
        sqlx::query_scalar("SELECT next_seq FROM flow.run WHERE run_id = $1")
            .bind(run_id)
            .fetch_one(pool)
            .await?;
    assert_eq!(stored_next_seq, lease.next_seq);
    assert!(recovery::load(pool, &lease).await.is_err());
    Ok(())
}

#[tokio::test]
#[ignore]
async fn snapshot_frontier_rejects_replaced_and_truncated_frames() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let run_id = save_snapshot(
        pool,
        "identity-replaced-frame",
        "snapshot-owner",
        1,
        b"exact-state-at-500",
        "{\"seq\":499}",
    )
    .await?;
    let lease = current_lease(pool, run_id, "snapshot-owner").await?;
    assert_eq!(lease.next_seq, 500);

    let control = snapshots::load(pool, &lease)
        .await?
        .expect("control snapshot");
    assert_eq!(control.next_seq, 500);
    assert_eq!(control.state, b"exact-state-at-500");
    let recovered = recovery::load(pool, &lease).await?;
    assert_eq!(recovered.snapshot, Some(b"exact-state-at-500".to_vec()));
    assert_eq!(recovered.next_seq, 500);
    assert!(recovered.tail.is_empty());

    sqlx::query("UPDATE flow.record SET body = substring(body FOR octet_length(body) - 1) WHERE run_id = $1")
        .bind(run_id)
        .execute(pool)
        .await?;
    assert!(snapshots::load(pool, &lease).await?.is_none());
    assert!(recovery::load(pool, &lease).await.is_err());

    let replacement_records = (0..499)
        .map(|_| Record {
            origin: "engine".into(),
            body: "{\"seq\":499}".into(),
        })
        .collect::<Vec<_>>();
    let replacement = codec::encode(&replacement_records)?;
    sqlx::query("UPDATE flow.record SET count = 499, body = $2 WHERE run_id = $1")
        .bind(run_id)
        .bind(replacement)
        .execute(pool)
        .await?;
    assert!(snapshots::load(pool, &lease).await?.is_none());
    assert!(recovery::load(pool, &lease).await.is_err());
    Ok(())
}

#[tokio::test]
#[ignore]
async fn snapshot_is_bound_to_full_prefix_even_after_frame_checksum_repair()
-> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let owner = "snapshot-owner";
    let run_id = save_snapshot(
        pool,
        "identity-prefix-content",
        owner,
        1,
        b"state-at-500",
        r#"{"seq":499}"#,
    )
    .await?;
    let lease = current_lease(pool, run_id, owner).await?;
    save_one_record(pool, &lease, b"not-due").await?;
    let lease = current_lease(pool, run_id, owner).await?;
    let cold = recovery::load(pool, &lease).await?;
    assert_eq!(cold.snapshot.as_deref(), Some(b"state-at-500".as_slice()));
    assert_eq!(cold.next_seq, 500);
    assert_eq!(cold.tail.len(), 1);

    let mut frame: Vec<u8> = sqlx::query_scalar(
        "SELECT body FROM flow.record WHERE run_id = $1 AND execution = $2 AND first_seq = 0",
    )
    .bind(run_id)
    .bind(lease.execution)
    .fetch_one(pool)
    .await?;
    let mut records = codec::decode(&frame)?;
    let digit = frame.len() - 2;
    assert_eq!(frame[digit], b'9');
    frame[digit] ^= 1;
    let replace = "UPDATE flow.record SET body = $3
                   WHERE run_id = $1 AND execution = $2 AND first_seq = 0";
    sqlx::query(replace)
        .bind(run_id)
        .bind(lease.execution)
        .bind(&frame)
        .execute(pool)
        .await?;
    assert!(snapshots::load(pool, &lease).await?.is_none());
    assert!(recovery::load(pool, &lease).await.is_err());

    records[499].body = r#"{"seq":498}"#.into();
    let repaired = codec::encode(&records)?;
    assert_eq!(repaired.len(), frame.len());
    sqlx::query(replace)
        .bind(run_id)
        .bind(lease.execution)
        .bind(repaired)
        .execute(pool)
        .await?;
    assert!(snapshots::load(pool, &lease).await?.is_none());
    let replay = recovery::load(pool, &lease).await?;
    assert!(replay.snapshot.is_none());
    assert_eq!(replay.next_seq, 0);
    records.extend(cold.tail);
    assert_eq!(replay.tail, records);
    Ok(())
}

#[tokio::test]
#[ignore]
async fn cold_recovery_exact_frontier_uses_snapshot_and_rejects_corrupt_compiled_graph(
) -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let run_id = save_snapshot(
        pool,
        "identity-compiled-graph",
        "snapshot-owner",
        1,
        b"exact-state-at-500",
        "{\"seq\":499}",
    )
    .await?;
    let lease = current_lease(pool, run_id, "snapshot-owner").await?;
    assert_eq!(lease.next_seq, 500);

    let cold = recovery::load(pool, &lease).await?;
    assert_eq!(
        cold.snapshot.as_deref(),
        Some(b"exact-state-at-500".as_slice())
    );
    assert_eq!(cold.next_seq, 500);
    assert!(cold.tail.is_empty());

    let digest: Vec<u8> = sqlx::query_scalar("SELECT graph_digest FROM flow.run WHERE run_id = $1")
        .bind(run_id)
        .fetch_one(pool)
        .await?;
    sqlx::query("UPDATE flow.graph SET body = $2 WHERE digest = $1")
        .bind(&digest)
        .bind(vec![1_u8])
        .execute(pool)
        .await?;

    assert!(matches!(
        recovery::load(pool, &lease).await,
        Err(sqlx::Error::Protocol(message)) if message == "graph digest mismatch"
    ));
    Ok(())
}

#[tokio::test]
#[ignore]
async fn wrong_version_future_snapshot_does_not_suppress_current_owner_snapshot(
) -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let owner = "snapshot-owner";

    let cadence_run = save_snapshot(
        pool,
        "identity-same-version-cadence",
        owner,
        1,
        b"state-at-500",
        "{\"seq\":499}",
    )
    .await?;
    let cadence_lease = current_lease(pool, cadence_run, owner).await?;
    save_one_record(pool, &cadence_lease, b"suppressed-at-501").await?;
    let cadence_current = current_lease(pool, cadence_run, owner).await?;
    let cadence_loaded = snapshots::load(pool, &cadence_current)
        .await?
        .ok_or_else(|| sqlx::Error::Protocol("same-version snapshot was lost".into()))?;
    assert_eq!(cadence_loaded.next_seq, 500);
    assert_eq!(cadence_loaded.state, b"state-at-500");

    let run_id = save_snapshot(
        pool,
        "identity-wrong-version-future",
        owner,
        1,
        b"state-at-500",
        "{\"seq\":499}",
    )
    .await?;
    let lease = current_lease(pool, run_id, owner).await?;
    assert_eq!(lease.next_seq, 500);
    let run_version: i32 =
        sqlx::query_scalar("SELECT engine_version FROM flow.run WHERE run_id = $1")
            .bind(run_id)
            .fetch_one(pool)
            .await?;
    assert_eq!(run_version, lease.version);

    sqlx::query(
        "UPDATE flow.snapshot
         SET engine_version = $2, next_seq = $3
         WHERE run_id = $1 AND execution = 0",
    )
    .bind(run_id)
    .bind(lease.version + 1)
    .bind(50_000_i64)
    .execute(pool)
    .await?;

    assert!(snapshots::load(pool, &lease).await?.is_none());
    save_one_record(pool, &lease, b"state-at-501").await?;
    let current = current_lease(pool, run_id, owner).await?;
    let loaded = snapshots::load(pool, &current)
        .await?
        .ok_or_else(|| sqlx::Error::Protocol("current snapshot was not loaded".into()))?;
    assert_eq!(loaded.next_seq, 501);
    assert_eq!(loaded.state, b"state-at-501");
    let run_version_after: i32 =
        sqlx::query_scalar("SELECT engine_version FROM flow.run WHERE run_id = $1")
            .bind(run_id)
            .fetch_one(pool)
            .await?;
    assert_eq!(run_version_after, lease.version);
    Ok(())
}

#[tokio::test]
#[ignore]
async fn swapped_snapshot_falls_back_to_same_version_history_and_preserves_json_order(
) -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let body = r#"{"z":1,"a":2.00,"nested":{"b":true,"a":null}}"#;
    let first = save_snapshot(
        pool,
        "identity-first",
        "snapshot-owner",
        1,
        b"first-state",
        body,
    )
    .await?;
    let second = save_snapshot(
        pool,
        "identity-second",
        "snapshot-owner",
        1,
        b"second-state",
        body,
    )
    .await?;
    let first_lease = current_lease(pool, first, "snapshot-owner").await?;
    assert_eq!(first_lease.next_seq, 500);

    sqlx::query(
        "UPDATE flow.snapshot AS target
         SET next_seq = source.next_seq, engine_version = source.engine_version, state = source.state
         FROM flow.snapshot AS source
         WHERE target.run_id = $1 AND source.run_id = $2
           AND target.execution = source.execution",
    )
    .bind(first)
    .bind(second)
    .execute(pool)
    .await?;

    assert!(snapshots::load(pool, &first_lease).await?.is_none());
    let (graph, records) = history::load(pool, &first_lease).await?;
    assert_eq!(graph, "{}");
    assert_eq!(records.len(), 500);
    assert!(records.iter().all(|record| record.body == body));
    assert_eq!(records[0].body, body);
    Ok(())
}

#[tokio::test]
#[ignore]
async fn forged_snapshot_sequence_is_rejected_and_authoritative_history_remains_available(
) -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let body = r#"{"first":1,"second":[3,2,1]}"#;
    let run_id = save_snapshot(
        pool,
        "identity-sequence",
        "snapshot-owner",
        1,
        b"sequence-state",
        body,
    )
    .await?;
    let lease = current_lease(pool, run_id, "snapshot-owner").await?;
    assert_eq!(lease.next_seq, 500);

    sqlx::query("UPDATE flow.snapshot SET next_seq = 499 WHERE run_id = $1 AND execution = 0")
        .bind(run_id)
        .execute(pool)
        .await?;

    assert!(snapshots::load(pool, &lease).await?.is_none());
    let (_, records) = history::load(pool, &lease).await?;
    assert_eq!(records.len(), 500);
    assert_eq!(records[499].body, body);
    Ok(())
}

#[tokio::test]
#[ignore]
async fn copied_valid_snapshot_with_wrong_run_and_version_falls_back_to_history(
) -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let body = r#"{"stable":true,"items":[1,2,3]}"#;
    let source = started(pool, "identity-copy-source", 1).await?;
    let target = started(pool, "identity-copy-target", 2).await?;
    let source_lease = current_lease(pool, source, "snapshot-owner").await?;
    let target_lease = current_lease(pool, target, "snapshot-owner").await?;
    save_turn(pool, &source_lease, b"source-state", body).await?;
    save_turn(pool, &target_lease, b"target-state", body).await?;
    let target_lease = current_lease(pool, target, "snapshot-owner").await?;
    assert_eq!(target_lease.next_seq, 500);

    sqlx::query(
        "UPDATE flow.snapshot AS target_snapshot
         SET next_seq = source_snapshot.next_seq,
             engine_version = source_snapshot.engine_version,
             log_bytes = source_snapshot.log_bytes,
             state = source_snapshot.state,
             checksum = source_snapshot.checksum
         FROM flow.snapshot AS source_snapshot
         WHERE target_snapshot.run_id = $1 AND source_snapshot.run_id = $2
           AND target_snapshot.execution = source_snapshot.execution",
    )
    .bind(target)
    .bind(source)
    .execute(pool)
    .await?;

    assert!(snapshots::load(pool, &target_lease).await?.is_none());
    let (graph, records) = history::load(pool, &target_lease).await?;
    assert_eq!(graph, "{}");
    assert_eq!(records.len(), 500);
    assert!(records.iter().all(|record| record.body == body));
    Ok(())
}

#[tokio::test]
#[ignore]
async fn corrupted_snapshot_checksum_is_ignored_and_intact_history_loads() -> Result<(), sqlx::Error>
{
    let db = super::fixture().await?;
    let pool = &db.pool;
    let body = r#"{"first":"kept","second":{"x":1.00,"y":2}}"#;
    let run_id = save_snapshot(
        pool,
        "identity-checksum",
        "snapshot-owner",
        1,
        b"checksum-state",
        body,
    )
    .await?;
    let lease = current_lease(pool, run_id, "snapshot-owner").await?;
    assert_eq!(lease.next_seq, 500);

    sqlx::query(
        "UPDATE flow.snapshot
         SET checksum = decode(repeat('00', 32), 'hex')
         WHERE run_id = $1 AND execution = 0",
    )
    .bind(run_id)
    .execute(pool)
    .await?;

    assert!(snapshots::load(pool, &lease).await?.is_none());
    let (graph, records) = history::load(pool, &lease).await?;
    assert_eq!(graph, "{}");
    assert_eq!(records.len(), 500);
    assert_eq!(records[0].body, body);
    assert_eq!(records[499].body, body);
    Ok(())
}

#[tokio::test]
#[ignore]
async fn earlier_engine_version_waits_for_the_matching_shard_owner() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let run_id = started(pool, "identity-version", 2).await?;
    let lease = current_lease(pool, run_id, "identity-version-owner").await?;
    assert_eq!(lease.version, 2);
    assert!(
        shard::claim(pool, lease.shard, "identity-old-version", &[1], 30_000)
            .await?
            .is_none()
    );
    let row = sqlx::query("SELECT engine_version, shard FROM flow.run WHERE run_id = $1")
        .bind(run_id)
        .fetch_one(pool)
        .await?;
    assert_eq!(row.try_get::<i32, _>("engine_version")?, 2);
    assert_eq!(row.try_get::<i16, _>("shard")?, lease.shard);
    Ok(())
}
