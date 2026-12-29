use scarlett_runtime::flow::store::{
    codec, history, runs, snapshots, turn,
    types::{Record, Save},
};
use sqlx::PgPool;
use uuid::Uuid;

async fn prepared_run(pool: &PgPool, key: &str) -> Result<Uuid, sqlx::Error> {
    runs::start(pool, "overlap", key, "{}", 1, "{}", None).await
}

async fn insert_batch(
    pool: &PgPool,
    run_id: Uuid,
    first_seq: i64,
    records: &[Record],
) -> Result<(), sqlx::Error> {
    let body = codec::encode(records).map_err(|error| sqlx::Error::Protocol(error.to_string()))?;
    sqlx::query(
        "INSERT INTO flow.record (run_id, execution, first_seq, count, body) VALUES ($1, 0, $2, $3, $4)",
    )
    .bind(run_id)
    .bind(first_seq)
    .bind(i32::try_from(records.len()).map_err(|error| sqlx::Error::Protocol(error.to_string()))?)
    .bind(body)
    .execute(pool)
    .await?;
    Ok(())
}

async fn set_run_totals(
    pool: &PgPool,
    run_id: Uuid,
    next_seq: i64,
    log_bytes: i64,
) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE flow.run SET next_seq = $2, log_bytes = $3 WHERE run_id = $1")
        .bind(run_id)
        .bind(next_seq)
        .bind(log_bytes)
        .execute(pool)
        .await?;
    Ok(())
}

fn record(origin: &str, body: &str) -> Record {
    Record {
        origin: origin.into(),
        body: body.into(),
    }
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn snapshot_load_rejects_max_first_seq_without_numeric_overflow() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let run_id = prepared_run(pool, "snapshot-max-first-seq").await?;
    let lease = super::lease(pool, run_id, "snapshot-max-first-seq").await?;
    let records = (0..500).map(|_| record("engine", "{}")).collect();
    assert!(
        turn::save(
            pool,
            &lease,
            &Save {
                records,
                snapshot: Some(b"snapshot-state".to_vec()),
                ..Save::default()
            }
        )
        .await?
    );
    let lease = super::lease(pool, run_id, "snapshot-max-first-seq").await?;
    assert!(snapshots::load(pool, &lease).await?.is_some());

    insert_batch(
        pool,
        run_id,
        i64::MAX,
        &[record("engine", "{\"malformed\":true}")],
    )
    .await?;

    match snapshots::load(pool, &lease).await {
        Ok(None) => {}
        Ok(Some(_)) => panic!("snapshot remained usable with an overflowing record"),
        Err(sqlx::Error::Database(error)) => {
            assert_ne!(error.code().as_deref(), Some("22003"));
        }
        Err(_) => {}
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn history_and_tail_reject_overlapping_batches_and_preserve_control(
) -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let control = prepared_run(pool, "overlap-control").await?;
    let control_records = vec![
        record("host", "{\"control\":1}"),
        record("engine", "{\"control\":2}"),
    ];
    insert_batch(pool, control, 0, &control_records).await?;
    let control_bytes: i64 = sqlx::query_scalar(
        "SELECT COALESCE(sum(octet_length(body)), 0)::bigint FROM flow.record WHERE run_id = $1 AND execution = 0",
    )
    .bind(control)
    .fetch_one(pool)
    .await?;
    set_run_totals(pool, control, 2, control_bytes).await?;
    let control_lease = super::lease(pool, control, "overlap-control").await?;
    let (_, loaded) = history::load(pool, &control_lease).await?;
    assert_eq!(loaded, control_records);
    assert_eq!(history::tail(pool, &control_lease, 0).await?, loaded);

    let corrupt = prepared_run(pool, "overlap-corrupt").await?;
    let first = vec![record("host", "{\"n\":1}"), record("engine", "{\"n\":2}")];
    let second = vec![record("engine", "{\"n\":2}"), record("host", "{\"n\":3}")];
    insert_batch(pool, corrupt, 0, &first).await?;
    insert_batch(pool, corrupt, 1, &second).await?;
    let corrupt_bytes: i64 = sqlx::query_scalar(
        "SELECT COALESCE(sum(octet_length(body)), 0)::bigint FROM flow.record WHERE run_id = $1 AND execution = 0",
    )
    .bind(corrupt)
    .fetch_one(pool)
    .await?;
    set_run_totals(pool, corrupt, 3, corrupt_bytes).await?;
    super::expire(pool, control_lease.shard).await?;
    let corrupt_lease = super::lease(pool, corrupt, "overlap-control").await?;
    assert!(history::load(pool, &corrupt_lease).await.is_err());
    assert!(history::tail(pool, &corrupt_lease, 0).await.is_err());
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn history_and_tail_reject_batch_count_beyond_next_seq_and_preserve_control(
) -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let control = prepared_run(pool, "count-control").await?;
    let control_records = vec![record("host", "{\"control\":1}")];
    insert_batch(pool, control, 0, &control_records).await?;
    let control_bytes: i64 = sqlx::query_scalar(
        "SELECT COALESCE(sum(octet_length(body)), 0)::bigint FROM flow.record WHERE run_id = $1 AND execution = 0",
    )
    .bind(control)
    .fetch_one(pool)
    .await?;
    set_run_totals(pool, control, 1, control_bytes).await?;
    let control_lease = super::lease(pool, control, "count-control").await?;
    let (_, loaded) = history::load(pool, &control_lease).await?;
    assert_eq!(loaded, control_records);
    assert_eq!(history::tail(pool, &control_lease, 0).await?, loaded);

    let corrupt = prepared_run(pool, "count-corrupt").await?;
    let records = vec![
        record("host", "{\"n\":1}"),
        record("engine", "{\"n\":2}"),
        record("host", "{\"n\":3}"),
    ];
    insert_batch(pool, corrupt, 0, &records).await?;
    let corrupt_bytes: i64 = sqlx::query_scalar(
        "SELECT COALESCE(sum(octet_length(body)), 0)::bigint FROM flow.record WHERE run_id = $1 AND execution = 0",
    )
    .bind(corrupt)
    .fetch_one(pool)
    .await?;
    set_run_totals(pool, corrupt, 2, corrupt_bytes).await?;
    super::expire(pool, control_lease.shard).await?;
    let corrupt_lease = super::lease(pool, corrupt, "count-control").await?;
    assert!(history::load(pool, &corrupt_lease).await.is_err());
    assert!(history::tail(pool, &corrupt_lease, 0).await.is_err());
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn tail_accepts_valid_middle_page_and_rejects_overlapping_predecessor(
) -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let control = prepared_run(pool, "middle-control").await?;
    let first = vec![record("host", "{\"n\":1}")];
    let rest = vec![record("engine", "{\"n\":2}"), record("host", "{\"n\":3}")];
    insert_batch(pool, control, 0, &first).await?;
    insert_batch(pool, control, 1, &rest).await?;
    let control_bytes: i64 = sqlx::query_scalar("SELECT COALESCE(sum(octet_length(body)), 0)::bigint FROM flow.record WHERE run_id = $1 AND execution = 0").bind(control).fetch_one(pool).await?;
    set_run_totals(pool, control, 3, control_bytes).await?;
    let control_lease = super::lease(pool, control, "middle-control").await?;
    assert_eq!(history::tail(pool, &control_lease, 1).await?, rest);
    let interior = history::tail(pool, &control_lease, 2).await?;
    assert_eq!(interior.len(), 1);
    assert_eq!(interior[0].origin, rest[1].origin);
    assert_eq!(interior[0].body, rest[1].body);

    let corrupt = prepared_run(pool, "middle-corrupt").await?;
    let overlapping = vec![record("host", "{\"n\":1}"), record("engine", "{\"n\":2}")];
    insert_batch(pool, corrupt, 0, &overlapping).await?;
    insert_batch(pool, corrupt, 1, &rest).await?;
    let corrupt_bytes: i64 = sqlx::query_scalar("SELECT COALESCE(sum(octet_length(body)), 0)::bigint FROM flow.record WHERE run_id = $1 AND execution = 0").bind(corrupt).fetch_one(pool).await?;
    set_run_totals(pool, corrupt, 3, corrupt_bytes).await?;
    super::expire(pool, control_lease.shard).await?;
    let corrupt_lease = super::lease(pool, corrupt, "middle-control").await?;
    assert!(history::tail(pool, &corrupt_lease, 1).await.is_err());
    super::expire(pool, corrupt_lease.shard).await?;

    let extra = prepared_run(pool, "middle-extra").await?;
    insert_batch(pool, extra, 0, &first).await?;
    insert_batch(pool, extra, 1, &overlapping).await?;
    let extra_bytes: i64 = sqlx::query_scalar("SELECT COALESCE(sum(octet_length(body)), 0)::bigint FROM flow.record WHERE run_id = $1 AND execution = 0").bind(extra).fetch_one(pool).await?;
    set_run_totals(pool, extra, 2, extra_bytes).await?;
    super::expire(pool, corrupt_lease.shard).await?;
    let extra_lease = super::lease(pool, extra, "middle-control").await?;
    assert!(history::tail(pool, &extra_lease, 1).await.is_err());
    assert!(history::load(pool, &extra_lease).await.is_err());
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn tail_and_load_reject_valid_body_with_wrong_log_bytes() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let run = prepared_run(pool, "wrong-bytes").await?;
    let records = vec![record("host", "{\"n\":1}"), record("engine", "{\"n\":2}")];
    insert_batch(pool, run, 0, &records).await?;
    let actual_bytes: i64 = sqlx::query_scalar("SELECT COALESCE(sum(octet_length(body)), 0)::bigint FROM flow.record WHERE run_id = $1 AND execution = 0")
        .bind(run)
        .fetch_one(pool)
        .await?;
    set_run_totals(pool, run, records.len() as i64, actual_bytes + 1).await?;
    let run_lease = super::lease(pool, run, "wrong-bytes").await?;
    assert!(history::load(pool, &run_lease).await.is_err());
    assert!(history::tail(pool, &run_lease, 0).await.is_err());
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn tail_rejects_corrupt_trailing_frame_after_initial_frame_would_finish(
) -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let run = prepared_run(pool, "trailing-frame-overlap").await?;
    let first = vec![
        record("host", "{\"n\":1}"),
        record("engine", "{\"n\":2}"),
        record("host", "{\"n\":3}"),
        record("engine", "{\"n\":4}"),
        record("host", "{\"n\":5}"),
    ];
    let second = vec![
        record("engine", "{\"n\":6}"),
        record("host", "{\"n\":7}"),
        record("engine", "{\"n\":8}"),
        record("host", "{\"n\":9}"),
        record("engine", "{\"n\":10}"),
    ];
    insert_batch(pool, run, 0, &first).await?;
    insert_batch(pool, run, 5, &second).await?;
    let log_bytes: i64 = sqlx::query_scalar(
        "SELECT COALESCE(sum(octet_length(body)), 0)::bigint FROM flow.record WHERE run_id = $1 AND execution = 0",
    )
    .bind(run)
    .fetch_one(pool)
    .await?;
    set_run_totals(pool, run, 10, log_bytes).await?;
    let lease = super::lease(pool, run, "trailing-frame-overlap").await?;
    assert_eq!(history::tail(pool, &lease, 5).await?, second);

    let trailing = vec![
        record("host", "{\"n\":8}"),
        record("engine", "{\"n\":9}"),
        record("host", "{\"n\":10}"),
    ];
    insert_batch(pool, run, 7, &trailing).await?;
    assert!(history::tail(pool, &lease, 5).await.is_err());
    assert!(history::load(pool, &lease).await.is_err());
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn tail_rejects_trailing_row_after_next_seq() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let run = prepared_run(pool, "trailing-after-next").await?;
    let first = vec![
        record("host", "{\"n\":1}"),
        record("engine", "{\"n\":2}"),
        record("host", "{\"n\":3}"),
        record("engine", "{\"n\":4}"),
        record("host", "{\"n\":5}"),
    ];
    let second = vec![
        record("engine", "{\"n\":6}"),
        record("host", "{\"n\":7}"),
        record("engine", "{\"n\":8}"),
        record("host", "{\"n\":9}"),
        record("engine", "{\"n\":10}"),
    ];
    insert_batch(pool, run, 0, &first).await?;
    insert_batch(pool, run, 5, &second).await?;
    let log_bytes: i64 = sqlx::query_scalar(
        "SELECT COALESCE(sum(octet_length(body)), 0)::bigint FROM flow.record WHERE run_id = $1 AND execution = 0",
    )
    .bind(run)
    .fetch_one(pool)
    .await?;
    set_run_totals(pool, run, 10, log_bytes).await?;
    let lease = super::lease(pool, run, "trailing-after-next").await?;
    assert!(history::tail(pool, &lease, 10).await?.is_empty());

    let trailing = vec![
        record("host", "{\"n\":11}"),
        record("engine", "{\"n\":12}"),
        record("host", "{\"n\":13}"),
    ];
    insert_batch(pool, run, 10, &trailing).await?;
    assert!(history::tail(pool, &lease, 10).await.is_err());
    Ok(())
}


#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn history_and_tail_reject_missing_intermediate_full_turn() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let before = vec![
        record("host", "{\"seq\":0}"),
        record("engine", "{\"seq\":1}"),
    ];
    let missing = vec![
        record("host", "{\"seq\":2}"),
        record("engine", "{\"seq\":3}"),
    ];
    let after = vec![
        record("host", "{\"seq\":4}"),
        record("engine", "{\"seq\":5}"),
    ];
    let corrupt = prepared_run(pool, "missing-turn-corrupt").await?;
    insert_batch(pool, corrupt, 0, &before).await?;
    insert_batch(pool, corrupt, 4, &after).await?;
    let corrupt_bytes: i64 = sqlx::query_scalar(
        "SELECT COALESCE(sum(octet_length(body)), 0)::bigint FROM flow.record WHERE run_id = $1 AND execution = 0",
    )
    .bind(corrupt)
    .fetch_one(pool)
    .await?;
    set_run_totals(pool, corrupt, 6, corrupt_bytes).await?;
    let corrupt_lease = super::lease(pool, corrupt, "missing-turn").await?;
    assert!(history::load(pool, &corrupt_lease).await.is_err());
    assert!(history::tail(pool, &corrupt_lease, 1).await.is_err());

    let control = prepared_run(pool, "missing-turn-control").await?;
    insert_batch(pool, control, 0, &before).await?;
    insert_batch(pool, control, 2, &missing).await?;
    insert_batch(pool, control, 4, &after).await?;
    let control_bytes: i64 = sqlx::query_scalar(
        "SELECT COALESCE(sum(octet_length(body)), 0)::bigint FROM flow.record WHERE run_id = $1 AND execution = 0",
    )
    .bind(control)
    .fetch_one(pool)
    .await?;
    set_run_totals(pool, control, 6, control_bytes).await?;
    let control_lease = super::lease(pool, control, "missing-turn").await?;
    let (_, loaded) = history::load(pool, &control_lease).await?;
    let expected: Vec<_> = [before, missing, after].into_iter().flatten().collect();
    assert_eq!(loaded, expected);
    let tail = history::tail(pool, &control_lease, 1).await?;
    assert_eq!(tail.first(), Some(&expected[1]));
    assert_eq!(tail.last(), Some(&expected[5]));
    assert_eq!(tail.len(), 5);
    Ok(())
}
