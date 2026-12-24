use super::*;
use crate::units::factory_scarlett_api_agent_controller::test_support::storage_at;
use axum::Router;
use futures_util::StreamExt;
use replay_db_rs::{ReplayDb, ToolPaths};
use std::{error::Error, sync::Arc};
use tokio::sync::{Notify, watch};
use tower::ServiceExt;

const THREAD_ID: &str = "memory-thread-a";
const OWNER_ID: &str = "local";
const DEDUP_THREAD_ID: &str = "memory-thread-c";

async fn subscribe(
    router: &Router,
    thread: &str,
    resource: &str,
    history: Value,
) -> Result<Response, Box<dyn Error>> {
    let input = json!({
        "threadId": thread,
        "resourceId": resource,
        "withInitialHistory": history,
        "withRunStatus": true
    });
    let request = Request::builder()
        .method(Method::POST)
        .uri("/api/agents/code-agent/threads/subscribe")
        .header(header::HOST, "localhost")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(input.to_string()))?;
    Ok(router.clone().oneshot(request).await?)
}

async fn subscribe_request(
    thread: &str,
    history: Value,
) -> Result<Request, Box<dyn Error>> {
    let input = json!({
        "threadId": thread,
        "resourceId": OWNER_ID,
        "withInitialHistory": history,
        "withRunStatus": true
    });
    Ok(Request::builder()
        .method(Method::POST)
        .uri("/api/agents/code-agent/threads/subscribe")
        .header(header::HOST, "localhost")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(input.to_string()))?)
}

async fn fixture() -> Result<(ReplayDb, Router), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    db.apply(include_str!("sql/factory-mastra-api-memory-seed.sql"))
        .await?;
    let storage = storage_at(&db.url());
    let (_stop, shutdown) = watch::channel(false);
    let runtime = crate::units::DispatchRuntime::new(storage.pool.clone(), shutdown);
    let router = crate::units::router(
        storage,
        Arc::default(),
        Arc::new(Notify::new()),
        crate::units::Original::Disabled,
        runtime,
    );

    Ok((db, router))
}

fn frame_json(frame: &[u8]) -> Result<Value, Box<dyn Error>> {
    let data = std::str::from_utf8(frame)?
        .strip_prefix("data: ")
        .ok_or("expected SSE data")?;
    Ok(serde_json::from_str(data)?)
}

async fn collect_frames<S, E>(stream: &mut S) -> Vec<Value>
where
    S: futures_util::Stream<Item = Result<Bytes, E>> + Unpin,
    E: std::error::Error,
{
    let mut frames = Vec::new();
    while let Ok(Some(frame)) = tokio::time::timeout(Duration::from_millis(1_500), stream.next()).await
    {
        match frame {
            Ok(bytes) => frames.push(frame_json(&bytes).unwrap_or(Value::Null)),
            Err(_) => break,
        }
    }
    frames
}

#[tokio::test]
async fn mounted_history_paginates_newest_messages_and_releases_idle_subscription()
-> Result<(), Box<dyn Error>> {
    let (_db, router) = fixture().await?;
    let forbidden = subscribe(&router, THREAD_ID, "other-resource", json!({"perPage":1})).await?;
    assert_eq!(forbidden.status(), StatusCode::FORBIDDEN);
    for invalid in [json!(0), json!(1.5), json!("2")] {
        let response = subscribe(&router, THREAD_ID, OWNER_ID, json!({"perPage":invalid})).await?;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let error: Value = serde_json::from_slice(&to_bytes(response.into_body(), 65_536).await?)?;
        assert_eq!(error["issues"][0]["field"], "withInitialHistory.perPage");
    }

    let mut all_ids = vec!["memory-message-a1".to_string(), "memory-message-a2".to_string()];
    for number in 3..=200 {
        all_ids.push(format!("memory-message-a{number:03}"));
    }
    let newest_two = vec![all_ids[198].clone(), all_ids[199].clone()];
    let newest_forty = all_ids[160..].to_vec();
    let two_exponent_zero: Value = serde_json::from_str("2e0")?;

    let key = ThreadKey::new(Some(OWNER_ID), THREAD_ID);
    for (history, expected_ids, has_more) in [
        (json!({"perPage":1}), vec!["memory-message-a200".to_string()], true),
        (json!({"perPage":2}), newest_two.clone(), true),
        (json!({"perPage":2.0}), newest_two.clone(), true),
        (json!({"perPage":two_exponent_zero}), newest_two.clone(), true),
        (json!({"perPage":1001}), all_ids.clone(), false),
        (json!({}), newest_forty.clone(), true),
        (json!(true), newest_forty.clone(), true),
    ] {
        let response = subscribe(&router, THREAD_ID, OWNER_ID, history.clone()).await?;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response.headers()[header::CONTENT_TYPE],
            "text/event-stream"
        );
        let mut stream = response.into_body().into_data_stream();
        let frame = tokio::time::timeout(Duration::from_secs(2), stream.next())
            .await?
            .ok_or("expected a history frame")??;
        let event = frame_json(&frame)?;
        assert_eq!(event["type"], "thread-history");
        assert_eq!(event["payload"]["hasMore"], has_more);
        let messages = event["payload"]["messages"]
            .as_array()
            .ok_or("expected history messages")?;
        let ids = messages
            .iter()
            .filter_map(|message| message["id"].as_str())
            .collect::<Vec<_>>();
        let expected: Vec<&str> = expected_ids.iter().map(String::as_str).collect();
        assert_eq!(ids, expected, "perPage {history}");
        drop(stream);
        assert!(!hub().lock().map_err(|_| "hub poisoned")?.contains_key(&key));
    }
    Ok(())
}

#[tokio::test]
async fn mounted_subscriber_ignores_stale_frames_and_outcomes_for_reused_public_run_id()
-> Result<(), Box<dyn Error>> {
    let (db, router) = fixture().await?;
    let thread = "memory-thread-b";
    let stale = begin_thread_run(Some(OWNER_ID), thread, "reused");
    let mut stream = subscribe(&router, thread, OWNER_ID, json!({"perPage":1}))
        .await?
        .into_body()
        .into_data_stream();
    let first = tokio::time::timeout(Duration::from_secs(2), stream.next())
        .await?
        .ok_or("expected history")??;
    assert_eq!(frame_json(&first)?["payload"]["activeRunId"], "reused");

    // Queue the superseded attempt's frame before the winner takes over; no
    // polling happens between the two events.
    stale.publish_sse_chunk("data: {\"type\":\"old-message\"}\n\n");
    let winner = begin_thread_run(Some(OWNER_ID), thread, "reused");
    drop(stale);

    let mut reconnect = subscribe(&router, thread, OWNER_ID, json!({"perPage":1}))
        .await?
        .into_body()
        .into_data_stream();
    let history = tokio::time::timeout(Duration::from_secs(2), reconnect.next())
        .await?
        .ok_or("expected reconnect history")??;
    assert_eq!(frame_json(&history)?["payload"]["activeRunId"], "reused");

    winner.publish_sse_chunk("data: {\"type\":\"winning-message\",\"runId\":\"reused\"}\n\n");
    winner.finish("completed");
    let expected_tail = [
        json!({"type":"winning-message","runId":"reused"}),
        json!({"type":"thread-run-status","runId":"reused","from":"AGENT","payload":{"status":"success"}}),
    ];
    for expected in expected_tail {
        let frame = tokio::time::timeout(Duration::from_secs(2), stream.next())
            .await?
            .ok_or("expected winning frame")??;
        assert_eq!(frame_json(&frame)?, expected);
        let frame = tokio::time::timeout(Duration::from_secs(2), reconnect.next())
            .await?
            .ok_or("expected reconnect winning frame")??;
        assert_eq!(frame_json(&frame)?, expected);
    }
    drop((stream, reconnect, router));
    db.stop().await?;
    Ok(())
}

#[tokio::test]
async fn mounted_history_does_not_duplicate_committed_answer() -> Result<(), Box<dyn Error>> {
    let (db, router) = fixture().await?;
    let thread = DEDUP_THREAD_ID;
    let lock_pool = sqlx::PgPool::connect(&db.url()).await?;
    let mut connection = lock_pool.acquire().await?;
    sqlx::query("BEGIN")
        .execute(&mut *connection)
        .await?;
    sqlx::query("LOCK TABLE scarlett_messages IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *connection)
        .await?;

    let request = subscribe_request(thread, json!({"perPage":2})).await?;
    let handler = tokio::spawn(router.clone().oneshot(request));
    // Let the handler attach and block on the locked table before producing frames.
    tokio::time::sleep(Duration::from_millis(300)).await;

    let run = begin_thread_run(Some(OWNER_ID), thread, "dedup-run");
    run.publish_sse_chunk(
        "data: {\"type\":\"start\",\"runId\":\"dedup-run\",\"from\":\"AGENT\",\"payload\":{\"id\":\"code-agent\",\"messageId\":\"memory-message-held\"}}\n\n\
         data: {\"type\":\"text-delta\",\"runId\":\"dedup-run\",\"from\":\"AGENT\",\"payload\":{\"id\":\"t-held\",\"text\":\"held answer\"}}\n\n",
    );
    let committed_at = chrono::Utc::now();
    sqlx::query(
        r#"INSERT INTO scarlett_messages (id, thread_id, content, "createdAt", "createdAtZ", role, type, "resourceId")
           VALUES ('memory-message-held', $1, '{"format":2,"parts":[{"type":"text","text":"held answer"}]}', $2, $3, 'assistant', 'v2', 'local')"#,
    )
    .bind(thread)
    .bind(committed_at.naive_utc())
    .bind(committed_at)
    .execute(&mut *connection)
    .await?;
    // Commit releases the table lock; the blocked handler resumes and reads the
    // committed row, so its history stamp is later than the pre-commit frames.
    sqlx::query("COMMIT")
        .execute(&mut *connection)
        .await?;
    run.publish_sse_chunk(
        "data: {\"type\":\"finish\",\"runId\":\"dedup-run\",\"from\":\"AGENT\",\"payload\":{\"stopCause\":\"model_finished\"}}\n\n",
    );
    run.publish_sse_chunk(
        "data: {\"type\":\"start\",\"runId\":\"dedup-run\",\"from\":\"AGENT\",\"payload\":{\"id\":\"code-agent\",\"messageId\":\"memory-message-later\"}}\n\n\
         data: {\"type\":\"text-delta\",\"runId\":\"dedup-run\",\"from\":\"AGENT\",\"payload\":{\"id\":\"t-later\",\"text\":\"later answer\"}}\n\n",
    );
    run.finish("completed");

    let response = handler.await??;
    assert_eq!(response.status(), StatusCode::OK);
    let mut stream = response.into_body().into_data_stream();
    let frames = collect_frames(&mut stream).await;

    let history: Vec<&Value> = frames
        .iter()
        .filter(|frame| frame["type"] == "thread-history")
        .collect();
    assert_eq!(history.len(), 1, "frames: {frames:?}");
    let held_messages = history[0]["payload"]["messages"]
        .as_array()
        .ok_or("expected history messages")?;
    let history_ids: Vec<&str> = held_messages
        .iter()
        .filter_map(|message| message["id"].as_str())
        .collect();
    assert_eq!(history_ids, ["memory-message-held"]);

    let held_deltas: Vec<&Value> = frames
        .iter()
        .filter(|frame| {
            frame["type"] == "text-delta" && frame["payload"]["text"] == "held answer"
        })
        .collect();
    assert!(held_deltas.is_empty(), "held answer duplicated live: {frames:?}");
    let later_deltas: Vec<&Value> = frames
        .iter()
        .filter(|frame| {
            frame["type"] == "text-delta" && frame["payload"]["text"] == "later answer"
        })
        .collect();
    assert_eq!(later_deltas.len(), 1, "later answer missing live: {frames:?}");
    let successes: Vec<&Value> = frames
        .iter()
        .filter(|frame| {
            frame["type"] == "thread-run-status" && frame["payload"]["status"] == "success"
        })
        .collect();
    assert_eq!(successes.len(), 1, "frames: {frames:?}");
    drop(stream);
    db.stop().await?;
    Ok(())
}

#[tokio::test]
async fn mounted_terminal_outcome_replays_after_lagged_reconnect() -> Result<(), Box<dyn Error>> {
    let (_db, router) = fixture().await?;
    let thread = DEDUP_THREAD_ID;
    let run = begin_thread_run(Some(OWNER_ID), thread, "overflow-lag");
    let response = subscribe(&router, thread, OWNER_ID, json!(false)).await?;
    assert_eq!(response.status(), StatusCode::OK);
    let mut stream = response.into_body().into_data_stream();
    for _ in 0..=EVENT_BUS_CAPACITY {
        run.publish_sse_chunk("data: {\"type\":\"frame\"}\n\n");
    }
    assert!(
        tokio::time::timeout(Duration::from_secs(2), stream.next())
            .await?
            .is_none()
    );
    drop(stream);
    run.finish("completed");

    let reconnect = subscribe(&router, thread, OWNER_ID, json!({"perPage":2}))
        .await?
        .into_body()
        .into_data_stream();
    let mut reconnect = reconnect;
    let first = tokio::time::timeout(Duration::from_secs(2), reconnect.next())
        .await?
        .ok_or("expected reconnect history")??;
    assert_eq!(frame_json(&first)?["type"], "thread-history");
    let second = tokio::time::timeout(Duration::from_secs(2), reconnect.next())
        .await?
        .ok_or("expected replayed terminal outcome")??;
    assert_eq!(
        frame_json(&second)?,
        json!({"type":"thread-run-status","runId":"overflow-lag","from":"AGENT","payload":{"status":"success"}})
    );
    Ok(())
}

#[tokio::test]
async fn a_slow_subscriber_does_not_continue_after_missing_messages() -> Result<(), Box<dyn Error>>
{
    let (_db, router) = fixture().await?;
    let thread = "memory-overflow-independent";
    let run = begin_thread_run(Some(OWNER_ID), thread, "overflow");
    let response = subscribe(&router, thread, OWNER_ID, json!(false)).await?;
    assert_eq!(response.status(), StatusCode::OK);
    let mut stream = response.into_body().into_data_stream();
    for _ in 0..=EVENT_BUS_CAPACITY {
        run.publish_sse_chunk("data: {\"type\":\"frame\"}\n\n");
    }
    assert!(
        tokio::time::timeout(Duration::from_secs(2), stream.next())
            .await?
            .is_none()
    );
    Ok(())
}