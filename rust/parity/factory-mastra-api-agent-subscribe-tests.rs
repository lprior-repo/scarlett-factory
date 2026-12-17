use super::*;
use crate::units::factory_mastra_api_agent_controller::test_support::storage_at;
use axum::Router;
use futures_util::StreamExt;
use replay_db_rs::{ReplayDb, ToolPaths};
use std::{error::Error, sync::Arc};
use tokio::sync::{Notify, watch};
use tower::ServiceExt;

const THREAD_ID: &str = "memory-thread-a";
const OWNER_ID: &str = "local";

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

#[tokio::test]
async fn mounted_history_paginates_newest_messages_and_releases_idle_subscription()
-> Result<(), Box<dyn Error>> {
    let (_db, router) = fixture().await?;
    let forbidden = subscribe(&router, THREAD_ID, "other-resource", json!({"perPage":1})).await?;
    assert_eq!(forbidden.status(), StatusCode::FORBIDDEN);
    for invalid in [
        json!(0),
        json!(1.5),
        json!(MAX_INITIAL_HISTORY_PER_PAGE + 1),
    ] {
        let response = subscribe(&router, THREAD_ID, OWNER_ID, json!({"perPage":invalid})).await?;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let error: Value = serde_json::from_slice(&to_bytes(response.into_body(), 65_536).await?)?;
        assert_eq!(error["issues"][0]["field"], "withInitialHistory.perPage");
    }

    let key = ThreadKey::new(Some(OWNER_ID), THREAD_ID);
    for (history, expected_ids, has_more) in [
        (json!({"perPage":1}), vec!["memory-message-a2"], true),
        (
            json!({"perPage":2}),
            vec!["memory-message-a1", "memory-message-a2"],
            false,
        ),
        (
            json!({}),
            vec!["memory-message-a1", "memory-message-a2"],
            false,
        ),
        (
            json!(true),
            vec!["memory-message-a1", "memory-message-a2"],
            false,
        ),
    ] {
        let response = subscribe(&router, THREAD_ID, OWNER_ID, history).await?;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response.headers()[header::CONTENT_TYPE],
            "text/event-stream"
        );
        let mut stream = response.into_body().into_data_stream();
        let frame = tokio::time::timeout(Duration::from_secs(2), stream.next())
            .await?
            .ok_or("expected a history frame")??;
        let data = std::str::from_utf8(&frame)?
            .strip_prefix("data: ")
            .ok_or("expected SSE data")?;
        let event: Value = serde_json::from_str(data)?;
        assert_eq!(event["type"], "thread-history");
        assert_eq!(event["payload"]["hasMore"], has_more);
        let messages = event["payload"]["messages"]
            .as_array()
            .ok_or("expected history messages")?;
        let ids = messages
            .iter()
            .filter_map(|message| message["id"].as_str())
            .collect::<Vec<_>>();
        assert_eq!(ids, expected_ids);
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
    let winner = begin_thread_run(Some(OWNER_ID), thread, "reused");
    let mut stream = subscribe(&router, thread, OWNER_ID, json!({"perPage":1}))
        .await?
        .into_body()
        .into_data_stream();
    let first = tokio::time::timeout(Duration::from_secs(2), stream.next())
        .await?
        .ok_or("expected history")??;
    assert_eq!(frame_json(&first)?["payload"]["activeRunId"], "reused");

    stale.publish_sse_chunk("data: {\"type\":\"old-message\"}\n\n");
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
    for expected in [
        json!({"type":"winning-message","runId":"reused"}),
        json!({"type":"thread-run-status","runId":"reused","from":"AGENT","payload":{"status":"success"}}),
    ] {
        let frame = tokio::time::timeout(Duration::from_secs(2), stream.next())
            .await?
            .ok_or("expected winning frame")??;
        assert_eq!(frame_json(&frame)?, expected);
    }
    drop((stream, reconnect, router));
    db.stop().await?;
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
fn frame_json(frame: &[u8]) -> Result<Value, Box<dyn Error>> {
    let data = std::str::from_utf8(frame)?
        .strip_prefix("data: ")
        .ok_or("expected SSE data")?;
    Ok(serde_json::from_str(data)?)
}
