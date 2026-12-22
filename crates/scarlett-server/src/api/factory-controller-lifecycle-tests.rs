use super::super::test_support::{registry, storage_at};
use super::*;

#[tokio::test]
async fn cold_workspace_restores_its_draft_not_another_sessions_thread()
-> Result<(), Box<dyn std::error::Error>> {
    let db = replay_db_rs::ReplayDb::start(replay_db_rs::ToolPaths::from_path()?).await?;
    let storage = storage_at(&db.url());
    crate::fresh_schema::ensure_public_schema(&mut *storage.pool.acquire().await?).await?;
    db.apply(include_str!(
        "../../../../rust/parity/sql/web-project-source-control-fixtures.sql"
    ))
    .await?;
    let host = "sc-fixture-session-local";
    let resource = "5c000000-0000-4000-8000-0000000000c1";
    let draft = "workspace-draft";
    open_sandbox_thread(&storage.pool, host, resource, "scarlett-code").await?;
    let metadata: Value = sqlx::query_scalar("SELECT metadata FROM scarlett_threads WHERE id = $1")
        .bind(host)
        .fetch_one(&storage.pool)
        .await?;
    assert_eq!(metadata["factorySessionId"], host);
    let cold_start = registry();
    let mut cold_shard = cold_start.shard(host).lock().await;
    let resumed = resume_session(&mut cold_shard, &storage, host)
        .await?
        .ok_or("sandbox thread could not be resumed after restart")?;
    assert_eq!(resumed.thread, host);
    drop(cold_shard);
    let created = handle(
        &registry(),
        &storage,
        "code",
        Some(&json!({"sessionId":host,"threadId":draft})),
        false,
        &json_headers(),
    )
    .await;
    assert_eq!(created.status(), StatusCode::OK);
    ensure_thread(
        &storage.pool,
        "other-session-in-the-same-project",
        resource,
        "",
    )
    .await?;
    let cold = registry();
    let mut shard = cold.shard(host).lock().await;
    let resumed = resume_session(&mut shard, &storage, host)
        .await?
        .ok_or("saved draft could not be resumed")?;
    assert_eq!(resumed.resource, resource);
    assert_eq!(resumed.thread, draft);
    Ok(())
}

#[tokio::test]
async fn invalid_create_body_precedes_resource_authorization() -> Result<(), Box<dyn std::error::Error>> {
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
    registry.shard("session").lock().await.insert(
        "session".to_owned(),
        Session {
            resource: "old".to_owned(),
            thread: "thread".to_owned(),
            tags: Map::<String, Value>::new(),
            stream: None,
            hub: Arc::new(ApprovalHub::default()),
        },
    );
    assert!(registry.set_resource("session", "new".to_owned()).await);
    assert_eq!(
        registry.resource_for("session").await.as_deref(),
        Some("new")
    );
    assert_eq!(registry.thread_for("session").await, None);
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

fn is_uuid(value: &str) -> bool {
    let bytes = value.as_bytes();
    bytes.len() == 36
        && [8usize, 13, 18, 23]
            .iter()
            .all(|index| bytes[*index] == b'-')
        && bytes[14] == b'4'
        && bytes
            .iter()
            .enumerate()
            .all(|(index, byte)| matches!(index, 8 | 13 | 18 | 23) || byte.is_ascii_hexdigit())
}

fn is_timestamp(value: &str) -> bool {
    let bytes = value.as_bytes();
    (bytes.len() == 24 || bytes.len() == 20)
        && bytes[4] == b'-'
        && bytes[7] == b'-'
        && bytes[10] == b'T'
        && bytes[bytes.len() - 1] == b'Z'
        && bytes[..4].iter().all(|byte| byte.is_ascii_digit())
        && bytes[5..7].iter().all(|byte| byte.is_ascii_digit())
        && bytes[8..10].iter().all(|byte| byte.is_ascii_digit())
        && bytes[11..13].iter().all(|byte| byte.is_ascii_digit())
        && bytes[13] == b':'
        && bytes[14..16].iter().all(|byte| byte.is_ascii_digit())
        && bytes[16] == b':'
        && bytes[17..19].iter().all(|byte| byte.is_ascii_digit())
}

fn normalize(value: &Value) -> Value {
    match value {
        Value::String(text) if is_uuid(text) => Value::String("<uuid>".to_owned()),
        Value::String(text) if is_timestamp(text) => Value::String("<t>".to_owned()),
        Value::Array(items) => Value::Array(items.iter().map(normalize).collect()),
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(key, item)| (key.clone(), normalize(item)))
                .collect(),
        ),
        other => other.clone(),
    }
}



fn pinned_case<'a>(pin: &'a Value, name: &str) -> &'a Value {
    pin["requests"]
        .as_array()
        .expect("requests")
        .iter()
        .find(|request| request["name"] == name)
        .expect("pinned case")
}


