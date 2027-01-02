use std::sync::Arc;
use std::time::Duration;

use scarlett_runtime::api_runs::{
    FollowConfig, FollowEnd, FollowFrom, ItemBody, PgEventSource, RunStatus, Scope,
    StreamPageRequest, follow, read_page,
};
use scarlett_runtime::flow::store::{
    inbox, turn,
    types::{Record, Save},
};
use sqlx::{PgPool, Row};
use uuid::Uuid;

const OWNER: &str = "run-stream";

fn scope(project: &str) -> Result<Scope, sqlx::Error> {
    Scope::new("run-stream", project).map_err(|error| sqlx::Error::Protocol(error.to_string()))
}

async fn source(pool: &PgPool, project: &str) -> Result<PgEventSource, sqlx::Error> {
    Ok(PgEventSource::new(pool.clone(), scope(project)?))
}

async fn seed(pool: &PgPool, project: &str, key: &str) -> Result<Uuid, sqlx::Error> {
    let run_id = crate::seed_run(pool, project, key, "{}", 1, "{\"input\":1}", None).await?;
    sqlx::query(
        "INSERT INTO public.scarlett_api_runs
         (org, project_id, run_id, request_digest, title, created_at)
         VALUES ($1, $2, $3, $4, $5, clock_timestamp())",
    )
    .bind("run-stream")
    .bind(project)
    .bind(run_id)
    .bind([0_u8; 32].as_slice())
    .bind(format!("{project}/{key}"))
    .execute(pool)
    .await?;
    Ok(run_id)
}

fn missing_item(message: &'static str) -> sqlx::Error {
    sqlx::Error::Protocol(message.into())
}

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
    tag: &str,
    count: usize,
) -> Result<(), sqlx::Error> {
    let lease = super::lease(pool, run_id, OWNER).await?;
    let applied = inbox::pending(pool, &lease)
        .await?
        .iter()
        .map(|message| message.id)
        .collect();
    let save = Save {
        applied,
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
    let run_id = seed(pool, "run_stream", "dense").await?;
    save_records(pool, run_id, "first", 3).await?;
    save_records(pool, run_id, "second", 2).await?;
    let lease = super::lease(pool, run_id, OWNER).await?;
    let restart = Save {
        records: records(2, "third"),
        restart: Some("{}".into()),
        ..Save::default()
    };
    assert!(turn::save(pool, &lease, &restart).await?);
    save_records(pool, run_id, "fourth", 1).await?;
    let seqs = stream_seqs(pool, run_id).await?;
    let expected: Vec<i64> = (1..=8).collect();
    assert_eq!(seqs, expected);
    assert_eq!(run_head(pool, run_id).await?, 8);
    let new_run = seed(pool, "other", "dense2").await?;
    save_records(pool, new_run, "other", 2).await?;
    assert_eq!(stream_seqs(pool, new_run).await?, vec![1, 2]);
    let foreign = source(pool, "other").await?;
    let denied = read_page(
        &foreign,
        StreamPageRequest {
            run: run_id,
            after: 0,
            limit: 10,
        },
    )
    .await;
    assert!(matches!(denied, Err(FollowEnd::NotFound)));
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn concurrent_writers_allocate_disjoint_dense_ranges() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let run_id = seed(pool, "run_stream", "concurrent").await?;
    let lease_a = super::lease(pool, run_id, OWNER).await?;
    let lease_b = super::lease(pool, run_id, OWNER).await?;
    let save_a = Save {
        records: records(2, "a"),
        ..Save::default()
    };
    let save_b = Save {
        records: records(3, "b"),
        ..Save::default()
    };
    let barrier = Arc::new(tokio::sync::Barrier::new(2));
    let barrier_a = Arc::clone(&barrier);
    let barrier_b = Arc::clone(&barrier);
    let pool_a = pool.clone();
    let pool_b = pool.clone();
    let writer_a = tokio::spawn(async move {
        barrier_a.wait().await;
        turn::save(&pool_a, &lease_a, &save_a).await
    });
    let writer_b = tokio::spawn(async move {
        barrier_b.wait().await;
        turn::save(&pool_b, &lease_b, &save_b).await
    });
    let result_a = writer_a
        .await
        .map_err(|error| sqlx::Error::Protocol(error.to_string()))??;
    let result_b = writer_b
        .await
        .map_err(|error| sqlx::Error::Protocol(error.to_string()))??;
    match (result_a, result_b) {
        (true, false) => save_records(pool, run_id, "b", 3).await?,
        (false, true) => save_records(pool, run_id, "a", 2).await?,
        _ => {
            return Err(sqlx::Error::Protocol(
                "expected one fenced concurrent save".into(),
            ));
        }
    }
    let rows = sqlx::query_as::<_, (i64, i32, i64, i32, i64, i32, i32)>(
        "SELECT r.first_seq, r.count, rs.first_stream_seq, rs.count, rs.first_record_seq, r.execution, rs.execution
         FROM flow.record r
         JOIN flow.run_stream rs ON rs.run_id = r.run_id
           AND rs.execution = r.execution AND rs.first_record_seq = r.first_seq
         WHERE r.run_id = $1 ORDER BY rs.first_stream_seq",
    )
    .bind(run_id)
    .fetch_all(pool)
    .await?;
    let record_batches: i64 =
        sqlx::query_scalar("SELECT count(*) FROM flow.record WHERE run_id = $1")
            .bind(run_id)
            .fetch_one(pool)
            .await?;
    let stream_batches: i64 =
        sqlx::query_scalar("SELECT count(*) FROM flow.run_stream WHERE run_id = $1")
            .bind(run_id)
            .fetch_one(pool)
            .await?;
    assert_eq!(record_batches, 2);
    assert_eq!(stream_batches, 2);
    assert_eq!(rows.len(), 2);
    let mut counts = [rows[0].1, rows[1].1];
    counts.sort_unstable();
    assert_eq!(counts, [2, 3]);
    assert_eq!(rows[0].0, 0);
    assert_eq!(rows[0].2, 1);
    assert_eq!(rows[1].0, i64::from(rows[0].1));
    assert_eq!(rows[1].2, 1 + i64::from(rows[0].1));
    assert_eq!(i64::from(rows[0].1) + i64::from(rows[1].1), 5);
    for row in rows {
        assert_eq!(row.0, row.4);
        assert_eq!(row.1, row.3);
        assert_eq!(row.5, row.6);
    }
    assert_eq!(run_head(pool, run_id).await?, 5);
    assert_eq!(stream_seqs(pool, run_id).await?, vec![1, 2, 3, 4, 5]);
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn rollback_leaves_no_gap() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let run_id = seed(pool, "run_stream", "rollback").await?;
    let function = format!(
        "CREATE FUNCTION flow.test_run_stream_fault() RETURNS trigger LANGUAGE plpgsql AS $fn$ BEGIN IF NEW.run_id = '{run_id}'::uuid THEN RAISE EXCEPTION 'forced stream allocation fault'; END IF; RETURN NEW; END $fn$"
    );
    sqlx::query(&function).execute(pool).await?;
    sqlx::query(
        "CREATE TRIGGER test_run_stream_fault BEFORE INSERT ON flow.run_stream FOR EACH ROW EXECUTE FUNCTION flow.test_run_stream_fault()",
    )
    .execute(pool)
    .await?;
    let lease = super::lease(pool, run_id, OWNER).await?;
    let save = Save {
        records: records(2, "rolled"),
        ..Save::default()
    };
    let error = turn::save(pool, &lease, &save)
        .await
        .err()
        .ok_or_else(|| missing_item("forced stream allocation must fail"))?;
    assert!(error.to_string().contains("forced stream allocation fault"));
    let record_count: i64 =
        sqlx::query_scalar("SELECT count(*) FROM flow.record WHERE run_id = $1")
            .bind(run_id)
            .fetch_one(pool)
            .await?;
    let stream_count: i64 =
        sqlx::query_scalar("SELECT count(*) FROM flow.run_stream WHERE run_id = $1")
            .bind(run_id)
            .fetch_one(pool)
            .await?;
    assert_eq!(record_count, 0);
    assert_eq!(stream_count, 0);
    assert_eq!(run_head(pool, run_id).await?, 0);
    sqlx::query("DROP TRIGGER test_run_stream_fault ON flow.run_stream")
        .execute(pool)
        .await?;
    sqlx::query("DROP FUNCTION flow.test_run_stream_fault()")
        .execute(pool)
        .await?;
    let retry = Save {
        records: records(2, "after"),
        ..Save::default()
    };
    assert!(turn::save(pool, &lease, &retry).await?);
    assert_eq!(run_head(pool, run_id).await?, 2);
    assert_eq!(stream_seqs(pool, run_id).await?, vec![1, 2]);
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn items_committed_between_replay_and_live_are_not_lost() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let run_id = seed(pool, "run_stream", "gap").await?;
    save_records(pool, run_id, "replay", 2).await?;
    let source = source(pool, "run_stream").await?;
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
        .ok_or_else(|| missing_item("first replay item"))?;
    assert_eq!(first.seq, 1);
    save_records(pool, run_id, "live", 2).await?;
    let mut seen = vec![first.seq];
    for _ in 0..3 {
        let item = following
            .next()
            .await
            .map_err(|e| sqlx::Error::Protocol(e.to_string()))?
            .ok_or_else(|| missing_item("stream item"))?;
        seen.push(item.seq);
    }
    assert_eq!(seen, vec![1, 2, 3, 4]);
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn terminal_status_without_terminal_item_is_not_retryable() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let run_id = seed(pool, "run_stream", "terminal").await?;
    save_records(pool, run_id, "body", 1).await?;
    sqlx::query(
        "UPDATE flow.run SET status = 'success', finished_at = clock_timestamp() WHERE run_id = $1",
    )
    .bind(run_id)
    .execute(pool)
    .await?;
    let source = source(pool, "run_stream").await?;
    let page = read_page(
        &source,
        StreamPageRequest {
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
        .ok_or_else(|| missing_item("record item"))?;
    assert_eq!(item.seq, 1);
    let end = following
        .next()
        .await
        .err()
        .ok_or_else(|| missing_item("terminal close"))?;
    assert_eq!(end, FollowEnd::Terminal);
    assert!(!end.retryable());
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn finished_run_attached_from_the_head_closes_cleanly() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let run_id = seed(pool, "run_stream", "head-finished").await?;
    save_records(pool, run_id, "body", 1).await?;
    sqlx::query(
        "UPDATE flow.run SET status = 'success', finished_at = clock_timestamp() WHERE run_id = $1",
    )
    .bind(run_id)
    .execute(pool)
    .await?;
    let source = source(pool, "run_stream").await?;
    let config = FollowConfig {
        buffer: 4,
        batch: 4,
        poll: Duration::from_millis(20),
        stall: Duration::from_secs(2),
    };
    let mut following = follow(source, run_id, FollowFrom::Head, config)
        .await
        .map_err(|e| sqlx::Error::Protocol(e.to_string()))?;
    let end = following
        .next()
        .await
        .map_err(|e| sqlx::Error::Protocol(e.to_string()))?;
    assert_eq!(end, None);
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn lifecycle_item_closes_the_stream_after_delivery() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let run_id = seed(pool, "run_stream", "lifecycle").await?;
    save_records(pool, run_id, "body", 1).await?;
    let lease = super::lease(pool, run_id, OWNER).await?;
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
    let source = source(pool, "run_stream").await?;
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
        .ok_or_else(|| missing_item("record"))?;
    assert_eq!(first.seq, 1);
    let second = following
        .next()
        .await
        .map_err(|e| sqlx::Error::Protocol(e.to_string()))?
        .ok_or_else(|| missing_item("lifecycle"))?;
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
    let run_id = seed(pool, "run_stream", "disconnect").await?;
    save_records(pool, run_id, "body", 2).await?;
    let source = source(pool, "run_stream").await?;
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
    save_records(pool, run_id, "after", 1).await?;
    assert_eq!(stream_seqs(pool, run_id).await?, vec![1, 2, 3]);
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn slow_reader_gets_visible_slow_reader_error() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let run_id = seed(pool, "run_stream", "slow").await?;
    save_records(pool, run_id, "body", 4).await?;
    let source = source(pool, "run_stream").await?;
    let config = FollowConfig {
        buffer: 1,
        batch: 4,
        poll: Duration::from_millis(20),
        stall: Duration::from_millis(50),
    };
    let mut following = follow(source, run_id, FollowFrom::After(0), config)
        .await
        .map_err(|e| sqlx::Error::Protocol(e.to_string()))?;
    tokio::time::sleep(Duration::from_millis(500)).await;
    let mut end = None;
    for _ in 0..8 {
        match tokio::time::timeout(Duration::from_secs(5), following.next()).await {
            Ok(Ok(Some(_))) => continue,
            Ok(Ok(None)) => break,
            Ok(Err(error)) => {
                end = Some(error);
                break;
            }
            Err(_) => {
                return Err(sqlx::Error::Protocol(
                    "follower parked instead of reporting a slow reader".into(),
                ));
            }
        }
    }
    let end =
        end.ok_or_else(|| sqlx::Error::Protocol("slow reader must surface an error".into()))?;
    assert!(end.to_string().contains("reader too slow"));
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn reconnect_inside_batch_skips_only_already_seen_events() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let run_id = seed(pool, "run_stream", "mid-batch").await?;
    save_records(pool, run_id, "batch", 5).await?;
    let source = source(pool, "run_stream").await?;
    let page = read_page(
        &source,
        StreamPageRequest {
            run: run_id,
            after: 2,
            limit: 10,
        },
    )
    .await
    .map_err(|error| sqlx::Error::Protocol(error.to_string()))?;
    assert_eq!(page.head, 5);
    assert!(!page.has_more);
    assert_eq!(
        page.items.iter().map(|item| item.seq).collect::<Vec<_>>(),
        vec![3, 4, 5]
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn checkpoint_follows_firing_finish_despite_later_timestamp() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let run_id = seed(pool, "run_stream", "positioned-checkpoint").await?;
    let lease = super::lease(pool, run_id, OWNER).await?;
    sqlx::query("INSERT INTO public.scarlett_api_run_stage_checkpoints (org, project_id, run_id, execution, firing, attempt, checkpoint_sha, branch, recorded_at) VALUES ($1,$2,$3,$4,7,1,'abcd','main',clock_timestamp() + interval '1 day')")
        .bind("run-stream").bind("run_stream").bind(run_id).bind(lease.execution).execute(pool).await?;
    let event = scarlett_flow::Event::Finished {
        firing: scarlett_flow::ids::FiringId::new(7), attempt: 1,
        outcome: scarlett_flow::engine::Outcome::new(scarlett_flow::engine::Status::Success, serde_json::Value::Null),
    };
    let save = Save {
        records: vec![
            Record { origin: "host".into(), body: serde_json::to_string(&event).map_err(|e| sqlx::Error::Protocol(e.to_string()))? },
            Record { origin: "engine".into(), body: "{\"kind\":\"next\"}".into() },
        ],
        ..Save::default()
    };
    assert!(turn::save(pool, &lease, &save).await?);
    let page = read_page(&source(pool, "run_stream").await?, StreamPageRequest { run: run_id, after: 0, limit: 10 })
        .await.map_err(|e| sqlx::Error::Protocol(e.to_string()))?;
    assert_eq!(page.head, 3);
    assert!(!page.has_more);
    assert_eq!(page.items.len(), 3);
    assert!(page.items[1].recorded_at > page.items[2].recorded_at);
    assert!(matches!(&page.items[0].body, ItemBody::Record { origin, .. } if origin == "host"));
    assert!(matches!(&page.items[1].body, ItemBody::Record { origin, body, .. } if origin == "checkpoint" && body["firing"] == 7));
    assert!(matches!(&page.items[2].body, ItemBody::Record { body, .. } if body["kind"] == "next"));
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn reordered_checkpoints_stream_once_across_retry_and_restart() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let run_id = seed(pool, "run_stream", "checkpoint-replay").await?;
    let lease = super::lease(pool, run_id, OWNER).await?;
    for firing in [7_i64, 8] {
        sqlx::query("INSERT INTO public.scarlett_api_run_stage_checkpoints (org, project_id, run_id, execution, firing, attempt, checkpoint_sha, branch) VALUES ($1,$2,$3,$4,$5,1,'abcd','main')")
            .bind("run-stream").bind("run_stream").bind(run_id).bind(lease.execution).bind(firing).execute(pool).await?;
    }
    let finished = |firing| -> Result<Record, sqlx::Error> {
        let event = scarlett_flow::Event::Finished {
            firing: scarlett_flow::ids::FiringId::new(firing), attempt: 1,
            outcome: scarlett_flow::engine::Outcome::new(scarlett_flow::engine::Status::Success, serde_json::Value::Null),
        };
        Ok(Record { origin: "host".into(), body: serde_json::to_string(&event).map_err(|e| sqlx::Error::Protocol(e.to_string()))? })
    };
    let save = Save { records: vec![finished(8)?, finished(7)?, finished(8)?], ..Save::default() };
    assert!(turn::save(pool, &lease, &save).await?);
    let first = read_page(&source(pool, "run_stream").await?, StreamPageRequest { run: run_id, after: 0, limit: 10 })
        .await.map_err(|e| sqlx::Error::Protocol(e.to_string()))?;
    let checkpoints: Vec<_> = first.items.iter().filter_map(|item| match &item.body {
        ItemBody::Record { origin, body, .. } if origin == "checkpoint" => body["firing"].as_i64(),
        _ => None,
    }).collect();
    assert_eq!(checkpoints, vec![8, 7]);
    assert_eq!(first.head, 5);
    let lease = super::lease(pool, run_id, OWNER).await?;
    let replay = Save { records: vec![finished(7)?, finished(8)?], ..Save::default() };
    assert!(turn::save(pool, &lease, &replay).await?);
    let resumed = read_page(&source(pool, "run_stream").await?, StreamPageRequest { run: run_id, after: first.head, limit: 10 })
        .await.map_err(|e| sqlx::Error::Protocol(e.to_string()))?;
    assert_eq!(resumed.head, 7);
    assert_eq!(resumed.items.len(), 2);
    assert!(resumed.items.iter().all(|item| matches!(&item.body, ItemBody::Record { origin, .. } if origin == "host")));
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn page_reads_dense_records_from_storage() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let run_id = seed(pool, "run_stream", "page").await?;
    save_records(pool, run_id, "one", 2).await?;
    save_records(pool, run_id, "two", 2).await?;
    let source = source(pool, "run_stream").await?;
    let page = read_page(
        &source,
        StreamPageRequest {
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
        StreamPageRequest {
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
        other => {
            return Err(sqlx::Error::Protocol(format!(
                "expected record, got {other:?}"
            )));
        }
    }
    Ok(())
}
