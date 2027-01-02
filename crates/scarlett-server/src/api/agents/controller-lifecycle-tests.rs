use super::super::test_support::{registry, storage_at};
use super::*;

#[tokio::test]
async fn invalid_create_body_precedes_resource_authorization()
-> Result<(), Box<dyn std::error::Error>> {
    let db = replay_db_rs::ReplayDb::start(replay_db_rs::ToolPaths::from_path()?).await?;
    let storage = storage_at(&db.url());
    let body = json!({
        "resourceId":"foreign-synthetic",
        "threadId":[]
    });
    let response = handle(
        &registry(),
        &storage,
        "code",
        Some(&body),
        false,
        &json_headers(),
        None,
    )
    .await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await?;
    let observed: Value = serde_json::from_slice(&bytes)?;
    assert_eq!(
        observed,
        json!({
            "error":"Invalid request body",
            "issues":[{"field":"threadId","message":"Invalid input: expected string, received array"}]
        })
    );
    Ok(())
}

#[tokio::test]
async fn clear_thread_binding_and_stream_track_live_session() {
    let (_shutdown, receiver) = tokio::sync::watch::channel(false);
    let registry = Registry::new(receiver);
    assert!(registry.stream_for("td-glm-live").await.is_none());
    assert!(
        !registry
            .clear_thread_binding("td-glm-live", "td-glm-live")
            .await
    );
    registry.shard("td-glm-live").lock().await.insert(
        "td-glm-live".to_owned(),
        Session {
            resource: "local".to_owned(),
            thread: "td-glm-live".to_owned(),
            tags: Map::new(),
            stream: None,
            hub: Arc::new(ApprovalHub::default()),
        },
    );
    assert_eq!(
        registry.thread_for("td-glm-live").await.as_deref(),
        Some("td-glm-live")
    );
    assert!(registry.stream_for("td-glm-live").await.is_none());
    assert!(
        !registry
            .clear_thread_binding("td-glm-live", "td-glm-other")
            .await
    );
    assert!(
        registry
            .clear_thread_binding("td-glm-live", "td-glm-live")
            .await
    );
    assert!(registry.thread_for("td-glm-live").await.is_none());
    assert!(
        !registry
            .clear_thread_binding("td-glm-live", "td-glm-live")
            .await
    );
}

#[tokio::test]
async fn set_resource_clears_live_thread_and_ignores_unknown_sessions() {
    let (shutdown, receiver) = watch::channel(false);
    drop(shutdown);
    let registry = Registry::new(receiver);
    let mut snapshot = stream::Snapshot::new(None);
    snapshot.binding = Some(("old".to_owned(), "thread".to_owned()));
    let events = stream::events(snapshot);
    registry.shard("session").lock().await.insert(
        "session".to_owned(),
        Session {
            resource: "old".to_owned(),
            thread: "thread".to_owned(),
            tags: Map::<String, Value>::new(),
            stream: Some(events.clone()),
            hub: Arc::new(ApprovalHub::default()),
        },
    );
    assert!(registry.set_resource("session", "new".to_owned()).await);
    assert_eq!(
        registry.resource_for("session").await.as_deref(),
        Some("new")
    );
    assert_eq!(registry.thread_for("session").await, None);
    assert!(registry.stream_for("session").await.is_none());
    assert!(
        events
            .subscribe(
                scarlett_runtime::stream::session_sse::SseView::Lean,
                std::time::Instant::now()
            )
            .is_err()
    );
    assert!(!registry.set_resource("missing", "new".to_owned()).await);
}

#[tokio::test]
async fn set_thread_returns_previous_and_rebinds() {
    let (_shutdown, receiver) = tokio::sync::watch::channel(false);
    let registry = Registry::new(receiver);
    let session = "thread-switch-unit-session";
    registry.shard(session).lock().await.insert(
        session.to_owned(),
        Session {
            resource: LOCAL.to_owned(),
            thread: "previous-thread".to_owned(),
            tags: Map::new(),
            stream: None,
            hub: Arc::new(ApprovalHub::default()),
        },
    );
    assert_eq!(
        registry.set_thread(session, "next-thread").await.as_deref(),
        Some("previous-thread")
    );
    assert_eq!(
        registry.thread_for(session).await.as_deref(),
        Some("next-thread")
    );
    assert!(
        registry
            .set_thread("absent-session", "next-thread")
            .await
            .is_none()
    );
}

fn json_headers() -> HeaderMap {
    let mut headers = HeaderMap::new();
    headers.insert(
        axum::http::header::CONTENT_TYPE,
        "application/json".parse().expect("static header"),
    );
    headers
}
