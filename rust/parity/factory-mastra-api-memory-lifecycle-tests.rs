use super::*;
use crate::units::factory_mastra_api_agent_controller::test_support::storage_at;
use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Method, header},
};
use replay_db_rs::{ReplayDb, ToolPaths};
use std::sync::Arc;
use tokio::sync::{Notify, watch};
use tower::ServiceExt;

const AGENT: &str = "code-agent";
const THREAD: &str = "memory-thread-c";
const MESSAGE: &str = "memory-message-c1";

async fn send(
    router: &Router,
    method: Method,
    path: &str,
    input: Option<Value>,
    expected: StatusCode,
) -> Result<Value, Box<dyn std::error::Error>> {
    let request = Request::builder()
        .method(method)
        .uri(path)
        .header(header::HOST, "127.0.0.1")
        .header(header::CONTENT_TYPE, "application/json")
        .body(input.map_or_else(Body::empty, |body| Body::from(body.to_string())))?;
    let response = router.clone().oneshot(request).await?;
    let status = response.status();
    let bytes = to_bytes(response.into_body(), 65_536).await?;
    let value = serde_json::from_slice::<Value>(&bytes)?;
    assert_eq!(status, expected, "{path}: {value}");
    Ok(value)
}

#[tokio::test]
async fn network_thread_and_message_lifecycle_persists_through_mounted_routes()
-> Result<(), Box<dyn std::error::Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let storage = storage_at(&db.url());
    crate::fresh_schema::ensure_public_schema(&mut *storage.pool.acquire().await?).await?;
    db.apply(include_str!("sql/factory-mastra-api-memory-seed.sql"))
        .await?;
    let (_stop, shutdown) = watch::channel(false);
    let runtime = crate::units::DispatchRuntime::new(storage.pool.clone(), shutdown);
    let router = crate::units::router(
        storage,
        Arc::default(),
        Arc::new(Notify::new()),
        crate::units::Original::Disabled,
        runtime,
    );

    let threads = "/api/memory/network/threads";
    let thread_path = format!("{threads}/{THREAD}");
    let agent_query = format!("?agentId={AGENT}");

    let created = send(
        &router,
        Method::POST,
        &format!("{threads}{agent_query}"),
        Some(json!({
            "resourceId": "local",
            "threadId": THREAD,
            "title": "Gamma thread",
            "metadata": {"rank": 3}
        })),
        StatusCode::OK,
    )
    .await?;
    assert_eq!(created["id"], THREAD);
    assert_eq!(created["title"], "Gamma thread");
    assert_eq!(created["metadata"]["rank"], 3);

    let read = send(&router, Method::GET, &thread_path, None, StatusCode::OK).await?;
    assert_eq!(read["title"], "Gamma thread");
    assert_eq!(read["metadata"]["rank"], 3);

    let patched = send(
        &router,
        Method::PATCH,
        &format!("{thread_path}{agent_query}"),
        Some(json!({"title": "Gamma renamed", "metadata": {"rank": 4}})),
        StatusCode::OK,
    )
    .await?;
    assert_eq!(patched["id"], THREAD);
    assert_eq!(patched["title"], "Gamma renamed");
    assert_eq!(patched["metadata"]["rank"], 4);

    let reread = send(&router, Method::GET, &thread_path, None, StatusCode::OK).await?;
    assert_eq!(reread["title"], "Gamma renamed");
    assert_eq!(reread["metadata"]["rank"], 4);

    let saved = send(
        &router,
        Method::POST,
        &format!("/api/memory/network/save-messages{agent_query}"),
        Some(json!({"messages": [{
            "id": MESSAGE,
            "threadId": THREAD,
            "resourceId": "local",
            "role": "user",
            "content": {"format": 2, "parts": [{"type": "text", "text": "third"}]}
        }]})),
        StatusCode::OK,
    )
    .await?;
    assert_eq!(saved["messages"][0]["id"], MESSAGE);
    assert_eq!(saved["messages"][0]["threadId"], THREAD);

    let messages_path = format!("{thread_path}/messages");
    let listed = send(&router, Method::GET, &messages_path, None, StatusCode::OK).await?;
    assert_eq!(listed["total"], 1);
    assert_eq!(listed["messages"][0]["id"], MESSAGE);
    assert_eq!(listed["messages"][0]["role"], "user");
    assert_eq!(
        listed["messages"][0]["content"]["parts"][0]["text"],
        "third"
    );

    let deleted_messages = send(
        &router,
        Method::POST,
        &format!("/api/memory/network/messages/delete{agent_query}"),
        Some(json!({"messageIds": [MESSAGE]})),
        StatusCode::OK,
    )
    .await?;
    assert_eq!(deleted_messages["success"], true);
    assert_eq!(
        deleted_messages["message"],
        "1 message deleted successfully"
    );

    let after_message_delete =
        send(&router, Method::GET, &messages_path, None, StatusCode::OK).await?;
    assert_eq!(after_message_delete["total"], 0);
    assert_eq!(after_message_delete["messages"], json!([]));

    let thread_deleted = send(
        &router,
        Method::DELETE,
        &format!("{thread_path}{agent_query}"),
        None,
        StatusCode::OK,
    )
    .await?;
    assert_eq!(thread_deleted["result"], "Thread deleted");

    let missing = send(
        &router,
        Method::GET,
        &thread_path,
        None,
        StatusCode::NOT_FOUND,
    )
    .await?;
    assert_eq!(missing["error"], "Thread not found");

    let missing_messages = send(
        &router,
        Method::GET,
        &messages_path,
        None,
        StatusCode::NOT_FOUND,
    )
    .await?;
    assert_eq!(missing_messages["error"], "Thread not found");

    Ok(())
}
