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

fn pin() -> Value {
    serde_json::from_slice(include_bytes!(
        "../../../../rust/parity/factory-controller-lifecycle-original.json"
    ))
    .expect("valid capture receipts")
}

fn pinned_case<'a>(pin: &'a Value, name: &str) -> &'a Value {
    pin["requests"]
        .as_array()
        .expect("requests")
        .iter()
        .find(|request| request["name"] == name)
        .expect("pinned case")
}

#[tokio::test]
async fn replay_captured_lifecycle_receipts() -> Result<(), Box<dyn std::error::Error>> {
    let db = replay_db_rs::ReplayDb::start(replay_db_rs::ToolPaths::from_path()?).await?;
    let storage = storage_at(&db.url());
    crate::fresh_schema::ensure_public_schema(&mut *storage.pool.acquire().await?).await?;
    let registry = registry();
    sqlx::query(
        "INSERT INTO scarlett_threads (id,\"resourceId\",title,metadata,\"createdAt\",\"updatedAt\") \
         VALUES ('lifecycle-foreign-thread','foreign-synthetic','Private synthetic','{}',now(),now())",
    )
    .execute(&storage.pool)
    .await?;
    let pin = pin();
    let cases: &[(&str, &str, bool)] = &[
        (
            "create_explicit",
            "{\"sessionId\":\"lifecycle-host\",\"resourceId\":\"local\",\"threadId\":\"lifecycle-first\",\"tags\":{\"team\":\"synthetic\",\"currentModeId\":\"ignored\",\"ownerId\":\"ignored\"}}",
            false,
        ),
        (
            "idempotent_host",
            "{\"sessionId\":\"lifecycle-host\"}",
            false,
        ),
        (
            "switch_exact_thread",
            "{\"sessionId\":\"lifecycle-host\",\"threadId\":\"lifecycle-second\"}",
            false,
        ),
        (
            "resume_by_thread",
            "{\"sessionId\":\"lifecycle-first\"}",
            false,
        ),
        ("reuse_resource", "{\"resourceId\":\"local\"}", false),
        (
            "mismatched_resource",
            "{\"sessionId\":\"lifecycle-host\",\"resourceId\":\"foreign-synthetic\"}",
            false,
        ),
        (
            "unauthorized_explicit_resource",
            "{\"sessionId\":\"lifecycle-other\",\"resourceId\":\"foreign-synthetic\"}",
            false,
        ),
        (
            "malformed_fields",
            "{\"sessionId\":5,\"resourceId\":false,\"threadId\":[],\"tags\":{\"team\":5}}",
            false,
        ),
        (
            "body_scope_removed",
            "{\"resourceId\":\"local\",\"sessionScope\":\"retired\"}",
            false,
        ),
        ("query_scope_removed", "{\"resourceId\":\"local\"}", true),
        ("missing_ids", "{\"threadId\":\"synthetic\"}", false),
        (
            "collision_foreign_thread",
            "{\"sessionId\":\"lifecycle-collision\",\"resourceId\":\"local\",\"threadId\":\"lifecycle-foreign-thread\"}",
            false,
        ),
        (
            "session_only_new_resource",
            "{\"sessionId\":\"lifecycle-new\",\"threadId\":\"lifecycle-new-thread\"}",
            false,
        ),
        (
            "existing_own_thread_keeps_tags",
            "{\"sessionId\":\"lifecycle-host\",\"threadId\":\"lifecycle-first\",\"tags\":{\"team\":\"different\"}}",
            false,
        ),
        (
            "empty_session_id",
            "{\"sessionId\":\"\",\"resourceId\":\"local\",\"threadId\":\"lifecycle-empty-session\"}",
            false,
        ),
        (
            "empty_resource_id",
            "{\"resourceId\":\"\",\"threadId\":\"lifecycle-empty-resource\"}",
            false,
        ),
        (
            "non_object_tags",
            "{\"resourceId\":\"local\",\"tags\":[\"synthetic\"]}",
            false,
        ),
        (
            "unknown_fields",
            "{\"resourceId\":\"local\",\"ignore\":\"synthetic\"}",
            false,
        ),
        (
            "both_scopes",
            "{\"resourceId\":\"local\",\"sessionScope\":null}",
            true,
        ),
        (
            "bad_body_and_foreign_resource",
            "{\"resourceId\":\"foreign-synthetic\",\"threadId\":[]}",
            false,
        ),
    ];
    for (name, body, removed_scope) in cases {
        let expected = pinned_case(&pin, name);
        let parsed: Value = serde_json::from_str(body).expect("case body");
        let response = super::handle(
            &registry,
            &storage,
            "code",
            Some(&parsed),
            *removed_scope,
            &json_headers(),
        )
        .await;
        assert_eq!(
            u64::from(response.status().as_u16()),
            expected["status"].as_u64().expect("status"),
            "{name}"
        );
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("response body");
        let observed: Value = serde_json::from_slice(&bytes).expect("json response body");
        assert_eq!(normalize(&observed), normalize(&expected["body"]), "{name}");
    }
    Ok(())
}
