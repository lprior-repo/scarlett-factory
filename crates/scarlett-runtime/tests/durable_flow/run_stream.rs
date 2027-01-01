use std::time::Duration;

use scarlett_runtime::api_runs::{
    FollowConfig, FollowFrom, ItemBody, PageRequest, PgEventSource, RunStatus, follow, read_page,
};
use scarlett_runtime::flow::store::{
    stream::{StreamAppend, append_flow_records},
    turn,
    types::{Record, Save},
};
use sqlx::{PgPool, Row};
use uuid::Uuid;

fn records(n: usize, tag: &str) -> Vec<Record> {
    (0..n)
        .map(|index| Record {
            origin: "engine".into(),
            body: format!("{{\"tag\":\"{tag}\",\"index\":{index}}}"),
        })
        .collect()
}

async fn save_records(
    pool: &PgPool,
    run_id: Uuid,
    owner: &str,
    tag: &str,
    count: usize,
) -> Result<(), sqlx::Error> {
    let lease = super::lease(pool, run_id, owner).await?;
    let save = Save {
        records: records(count, tag),
        ..Save::default()
    };
    assert!(turn::save(pool, &lease, &save).await?);
    Ok(())
}

async fn stream_seqs(pool: &PgPool, run_id: Uuid) -> Result<Vec<i64>, sqlx::Error> {
    let rows = sqlx::query(
        "SELECT rs.first_stream_seq, rs.count FROM flow.run_stream rs WHERE rs.run_id = $1 ORDER BY rs.first_stream_seq",
    )
    .bind(run_id)
    .fetch_all(pool)
    .await?;
    let mut seqs = Vec::new();
    for row in rows {
        let first: i64 = row.try_get("first_stream_seq")?;
        let count: i32 = row.try_get("count")?;
        for offset in 0..count as i64 {
            seqs.push(first + offset);
        }
    }
    Ok(seqs)
}

async fn run_head(pool: &PgPool, run_id: Uuid) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar("SELECT stream_head FROM flow.run WHERE run_id = $1")
        .bind(run_id)
        .fetch_one(pool)
        .await
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn dense_numbering_survives_restart_and_new_execution() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let run_id =
        crate::seed_run(pool, "run_stream", "dense", "{}", 1, "{\"input\":1}", None).await?;
    save_records(pool, run_id, "dense-a", "first", 3).await?;
    save_records(pool, run_id, "dense-b", "second", 2).await?;
    let lease = super::lease(pool, run_id, "dense-c").await?;
    let restart = Save {
        records: records(2, "third"),
        restart: Some("{}".into()),
        ..Save::default()
    };
    assert!(turn::save(pool, &lease, &restart).await?);
    save_records(pool, run_id, "dense-d", "fourth", 1).await?;
    let seqs = stream_seqs(pool, run_id).await?;
    let expected: Vec<i64> = (1..=8).collect();
    assert_eq!(seqs, expected);
    assert_eq!(run_head(pool, run_id).await?, 8);
    let new_run =
        crate::seed_run(pool, "run_stream", "dense2", "{}", 1, "{\"input\":1}", None).await?;
    save_records(pool, new_run, "dense-e", "other", 2).await?;
    assert_eq!(stream_seqs(pool, new_run).await?, vec![1, 2]);
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn concurrent_writers_allocate_disjoint_dense_ranges() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let run_id = crate::seed_run(
        pool,
        "run_stream",
        "concurrent",
        "{}",
        1,
        "{\"input\":1}",
        None,
    )
    .await?;
    let packed_a = scarlett_runtime::flow::store::codec::encode(&records(2, "a"))?;
    let packed_b = scarlett_runtime::flow::store::codec::encode(&records(3, "b"))?;
    let pool_a = pool.clone();
    let pool_b = pool.clone();
    let writer_a = tokio::spawn(async move {
        let mut tx = pool_a.begin().await?;
        sqlx::query("INSERT INTO flow.record (run_id, execution, first_seq, count, body) VALUES ($1, 0, 0, 2, $2)")
            .bind(run_id)
            .bind(&packed_a)
            .execute(&mut *tx)
            .await?;
        let items = [StreamAppend {
            run_id,
            execution: 0,
            first_seq: 0,
            record_count: 2,
            packed_records: packed_a.as_slice(),
        }];
        let ranges = append_flow_records(&mut tx, &items).await?;
        tx.commit().await?;
        Ok::<_, sqlx::Error>(ranges[0])
    });
    let writer_b = tokio::spawn(async move {
        let mut tx = pool_b.begin().await?;
        sqlx::query("INSERT INTO flow.record (run_id, execution, first_seq, count, body) VALUES ($1, 0, 10, 3, $2)")
            .bind(run_id)
            .bind(&packed_b)
            .execute(&mut *tx)
            .await?;
        let items = [StreamAppend {
            run_id,
            execution: 0,
            first_seq: 10,
            record_count: 3,
            packed_records: packed_b.as_slice(),
        }];
        let ranges = append_flow_records(&mut tx, &items).await?;
        tx.commit().await?;
        Ok::<_, sqlx::Error>(ranges[0])
    });
    let range_a = writer_a
        .await
        .map_err(|e| sqlx::Error::Protocol(e.to_string()))??;
    let range_b = writer_b
        .await
        .map_err(|e| sqlx::Error::Protocol(e.to_string()))??;
    let mut ranges = [range_a, range_b];
    ranges.sort_by_key(|range| range.first_stream_seq);
    assert_eq!(ranges[0].first_stream_seq, 1);
    assert_eq!(ranges[0].last_stream_seq, 2);
    assert_eq!(ranges[1].first_stream_seq, 3);
    assert_eq!(ranges[1].last_stream_seq, 5);
    assert_eq!(run_head(pool, run_id).await?, 5);
    assert_eq!(stream_seqs(pool, run_id).await?, vec![1, 2, 3, 4, 5]);
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn rollback_leaves_no_gap() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let run_id = crate::seed_run(
        pool,
        "run_stream",
        "rollback",
        "{}",
        1,
        "{\"input\":1}",
        None,
    )
    .await?;
    let mut tx = pool.begin().await?;
    let packed = scarlett_runtime::flow::store::codec::encode(&records(2, "rolled"))?;
    sqlx::query("INSERT INTO flow.record (run_id, execution, first_seq, count, body) VALUES ($1, 0, 0, 2, $2)")
        .bind(run_id)
        .bind(&packed)
        .execute(&mut *tx)
        .await?;
    let items = [StreamAppend {
        run_id,
        execution: 0,
        first_seq: 0,
        record_count: 2,
        packed_records: packed.as_slice(),
    }];
    let range = append_flow_records(&mut tx, &items).await?[0];
    assert_eq!(range.first_stream_seq, 1);
    tx.rollback().await?;
    assert_eq!(run_head(pool, run_id).await?, 0);
    save_records(pool, run_id, "rollback-b", "after", 2).await?;
    assert_eq!(stream_seqs(pool, run_id).await?, vec![1, 2]);
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn items_committed_between_replay_and_live_are_not_lost() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let run_id = crate::seed_run(pool, "run_stream", "gap", "{}", 1, "{\"input\":1}", None).await?;
    save_records(pool, run_id, "gap-a", "replay", 2).await?;
    let source = PgEventSource::new(pool.clone());
    let config = FollowConfig {
        buffer: 8,
        batch: 8,
        poll: Duration::from_millis(20),
        stall: Duration::from_secs(2),
    };
    let mut following = follow(source, run_id, FollowFrom::After(0), config)
        .await
        .map_err(|e| sqlx::Error::Protocol(e.to_string()))?;
    let first = following
        .next()
        .await
        .map_err(|e| sqlx::Error::Protocol(e.to_string()))?
        .expect("first replay item");
    assert_eq!(first.seq, 1);
    save_records(pool, run_id, "gap-b", "live", 2).await?;
    let mut seen = vec![first.seq];
    for _ in 0..3 {
        let item = following
            .next()
            .await
            .map_err(|e| sqlx::Error::Protocol(e.to_string()))?
            .expect("stream item");
        seen.push(item.seq);
    }
    assert_eq!(seen, vec![1, 2, 3, 4]);
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn terminal_status_without_terminal_item_yields_visible_error() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let run_id = crate::seed_run(
        pool,
        "run_stream",
        "terminal",
        "{}",
        1,
        "{\"input\":1}",
        None,
    )
    .await?;
    save_records(pool, run_id, "terminal-a", "body", 1).await?;
    sqlx::query(
        "UPDATE flow.run SET status = 'success', finished_at = clock_timestamp() WHERE run_id = $1",
    )
    .bind(run_id)
    .execute(pool)
    .await?;
    let source = PgEventSource::new(pool.clone());
    let page = read_page(
        &source,
        PageRequest {
            run: run_id,
            after: 0,
            limit: 10,
        },
    )
    .await
    .map_err(|e| sqlx::Error::Protocol(e.to_string()))?;
    assert_eq!(page.status, RunStatus::Succeeded);
    assert_eq!(page.head, 1);
    assert_eq!(page.items.len(), 1);
    assert!(matches!(page.items[0].body, ItemBody::Record { .. }));
    let config = FollowConfig {
        buffer: 4,
        batch: 4,
        poll: Duration::from_millis(20),
        stall: Duration::from_secs(2),
    };
    let mut following = follow(source, run_id, FollowFrom::After(0), config)
        .await
        .map_err(|e| sqlx::Error::Protocol(e.to_string()))?;
    let item = following
        .next()
        .await
        .map_err(|e| sqlx::Error::Protocol(e.to_string()))?
        .expect("record item");
    assert_eq!(item.seq, 1);
    let end = following
        .next()
        .await
        .expect_err("terminal item never arrives");
    assert!(end.to_string().contains("terminal item never arrived"));
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn lifecycle_item_closes_the_stream_after_delivery() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let run_id = crate::seed_run(
        pool,
        "run_stream",
        "lifecycle",
        "{}",
        1,
        "{\"input\":1}",
        None,
    )
    .await?;
    save_records(pool, run_id, "lifecycle-a", "body", 1).await?;
    let lease = super::lease(pool, run_id, "lifecycle-b").await?;
    let terminal_record = Record {
        origin: "host".into(),
        body: "{\"kind\":\"run.lifecycle\",\"transition\":\"succeeded\",\"status\":{\"kind\":\"succeeded\",\"reason\":\"completed\"}}".into(),
    };
    let save = Save {
        records: vec![terminal_record],
        finish: Some(("success".into(), "{}".into())),
        ..Save::default()
    };
    assert!(turn::save(pool, &lease, &save).await?);
    let source = PgEventSource::new(pool.clone());
    let config = FollowConfig {
        buffer: 4,
        batch: 4,
        poll: Duration::from_millis(20),
        stall: Duration::from_secs(2),
    };
    let mut following = follow(source, run_id, FollowFrom::After(0), config)
        .await
        .map_err(|e| sqlx::Error::Protocol(e.to_string()))?;
    let first = following
        .next()
        .await
        .map_err(|e| sqlx::Error::Protocol(e.to_string()))?
        .expect("record");
    assert_eq!(first.seq, 1);
    let second = following
        .next()
        .await
        .map_err(|e| sqlx::Error::Protocol(e.to_string()))?
        .expect("lifecycle");
    assert_eq!(second.seq, 2);
    assert!(matches!(
        second.body,
        ItemBody::Lifecycle {
            status: RunStatus::Succeeded
        }
    ));
    let closed = following
        .next()
        .await
        .map_err(|e| sqlx::Error::Protocol(e.to_string()))?;
    assert!(closed.is_none());
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn client_disconnect_frees_the_follow_task() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let run_id = crate::seed_run(
        pool,
        "run_stream",
        "disconnect",
        "{}",
        1,
        "{\"input\":1}",
        None,
    )
    .await?;
    save_records(pool, run_id, "disconnect-a", "body", 2).await?;
    let source = PgEventSource::new(pool.clone());
    let config = FollowConfig {
        buffer: 1,
        batch: 4,
        poll: Duration::from_millis(20),
        stall: Duration::from_secs(5),
    };
    let following = follow(source, run_id, FollowFrom::After(0), config)
        .await
        .map_err(|e| sqlx::Error::Protocol(e.to_string()))?;
    drop(following);
    tokio::time::sleep(Duration::from_millis(100)).await;
    save_records(pool, run_id, "disconnect-b", "after", 1).await?;
    assert_eq!(stream_seqs(pool, run_id).await?, vec![1, 2, 3]);
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn slow_reader_gets_visible_slow_reader_error() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let run_id =
        crate::seed_run(pool, "run_stream", "slow", "{}", 1, "{\"input\":1}", None).await?;
    save_records(pool, run_id, "slow-a", "body", 4).await?;
    let source = PgEventSource::new(pool.clone());
    let config = FollowConfig {
        buffer: 1,
        batch: 4,
        poll: Duration::from_millis(20),
        stall: Duration::from_millis(50),
    };
    let mut following = follow(source, run_id, FollowFrom::After(0), config)
        .await
        .map_err(|e| sqlx::Error::Protocol(e.to_string()))?;
    let mut end = None;
    for _ in 0..8 {
        match following.next().await {
            Ok(Some(_)) => continue,
            Ok(None) => break,
            Err(error) => {
                end = Some(error);
                break;
            }
        }
    }
    let end = end.expect("slow reader must surface an error");
    assert!(end.to_string().contains("reader too slow"));
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn page_reads_dense_records_from_storage() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let run_id =
        crate::seed_run(pool, "run_stream", "page", "{}", 1, "{\"input\":1}", None).await?;
    save_records(pool, run_id, "page-a", "one", 2).await?;
    save_records(pool, run_id, "page-b", "two", 2).await?;
    let source = PgEventSource::new(pool.clone());
    let page = read_page(
        &source,
        PageRequest {
            run: run_id,
            after: 0,
            limit: 3,
        },
    )
    .await
    .map_err(|e| sqlx::Error::Protocol(e.to_string()))?;
    assert!(page.has_more);
    assert_eq!(page.head, 4);
    assert_eq!(page.items.len(), 3);
    assert_eq!(page.items[0].seq, 1);
    assert_eq!(page.items[2].seq, 3);
    let rest = read_page(
        &source,
        PageRequest {
            run: run_id,
            after: 3,
            limit: 3,
        },
    )
    .await
    .map_err(|e| sqlx::Error::Protocol(e.to_string()))?;
    assert!(!rest.has_more);
    assert_eq!(rest.items.len(), 1);
    assert_eq!(rest.items[0].seq, 4);
    match &rest.items[0].body {
        ItemBody::Record { origin, body, .. } => {
            assert_eq!(origin, "engine");
            assert_eq!(body["tag"], "two");
        }
        other => panic!("expected record, got {other:?}"),
    }
    Ok(())
}
