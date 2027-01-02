use std::error::Error;

use axum::{
    body::{Body, to_bytes},
    http::{Method, Request, StatusCode, header},
};
use replay_db_rs::{ReplayDb, ToolPaths};
use serde_json::{Value, json};
use tower::ServiceExt;

#[tokio::test]
async fn mounted_history_pages_persisted_messages_and_hides_other_resources()
-> Result<(), Box<dyn Error + Send + Sync>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let storage = crate::units::agent_controller::test_support::storage_at(&db.url());
    let pool = storage.pool.clone();
    crate::fresh_schema::ensure_public_schema(&mut *pool.acquire().await?).await?;
    sqlx::query("INSERT INTO projects (id,org_id,created_by,name,created_at,updated_at) VALUES ('00000000-0000-4000-8000-000000000001','local','local','Fixture',now(),now())").execute(&pool).await?;

    for (thread_id, resource_id) in [
        ("history-session-a", "local"),
        ("history-thread-a", "local"),
        ("history-session-b", "history-session-b"),
        ("history-thread-b", "history-session-b"),
    ] {
        sqlx::query(
            r#"INSERT INTO scarlett_threads (id, "resourceId", title, metadata, "createdAt", "updatedAt", "createdAtZ", "updatedAtZ")
               VALUES ($1, $2, 'history fixture', '{}'::jsonb, NOW(), NOW(), NOW(), NOW())"#,
        )
        .bind(thread_id)
        .bind(resource_id)
        .execute(&pool)
        .await?;
    }

    for (id, role, content, created_at, resource_id) in [
        (
            "history-a-1",
            "user",
            r#"{"format":2,"parts":[{"type":"text","text":"oldest"}]}"#,
            "2026-02-01T00:00:01Z",
            "local",
        ),
        (
            "history-a-2",
            "assistant",
            r#"{"format":2,"parts":[{"type":"text","text":"middle"}]}"#,
            "2026-02-01T00:00:02Z",
            "local",
        ),
        (
            "history-a-3",
            "assistant",
            r#"{"format":2,"parts":[{"type":"text","text":"newest"}]}"#,
            "2026-02-01T00:00:03Z",
            "local",
        ),
        (
            "history-a-private",
            "user",
            r#"{"format":2,"parts":[{"type":"text","text":"other resource"}]}"#,
            "2026-02-01T00:00:04Z",
            "history-session-b",
        ),
    ] {
        sqlx::query(
            r#"INSERT INTO scarlett_messages (id, thread_id, content, role, type, "createdAt", "createdAtZ", "resourceId")
               VALUES ($1, 'history-thread-a', $3, $2, 'text', $4::timestamptz AT TIME ZONE 'UTC', $4::timestamptz, $5)"#,
        )
        .bind(id)
        .bind(role)
        .bind(content)
        .bind(created_at)
        .bind(resource_id)
        .execute(&pool)
        .await?;
    }

    sqlx::query(r#"UPDATE scarlett_messages SET "createdAt"='2026-02-02' WHERE id='history-a-1'"#)
        .execute(&pool)
        .await?;

    sqlx::query("UPDATE scarlett_threads SET org_id='local', project_id='00000000-0000-4000-8000-000000000001'").execute(&pool).await?;
    let router = crate::units::test_app(storage);
    let read = |path: &'static str| {
        let router = router.clone();
        async move {
            let request = Request::builder()
                .extension(crate::connection_metadata::loopback())
                .method(Method::GET)
                .uri(path)
                .header(header::HOST, "localhost")
                .header(header::ORIGIN, "http://localhost")
                .header("x-scarlett-project", "00000000-0000-4000-8000-000000000001")
                .body(Body::empty())?;
            let response = router.oneshot(request).await?;
            let status = response.status();
            let bytes = to_bytes(response.into_body(), 65_536).await?;
            let body: Value = serde_json::from_slice(&bytes)?;
            Ok::<_, Box<dyn Error + Send + Sync>>((status, body))
        }
    };

    let (status, first_page) = read("/api/agent-controller/code/sessions/history-session-a/threads/history-thread-a/messages?page=0&perPage=2").await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(first_page["total"], json!(3));
    assert_eq!(first_page["page"], json!(0));
    assert_eq!(first_page["perPage"], json!(2));
    assert_eq!(first_page["hasMore"], json!(true));
    assert_eq!(
        first_page["messages"]
            .as_array()
            .ok_or("messages missing")?
            .iter()
            .map(|message| message["id"].as_str().unwrap_or_default())
            .collect::<Vec<_>>(),
        ["history-a-3", "history-a-2"]
    );
    assert_eq!(
        first_page["messages"][0],
        json!({
            "id":"history-a-3",
            "role":"assistant",
            "content":{"format":2,"parts":[{"type":"text","text":"newest"}]},
            "createdAt":"2026-02-01T00:00:03.000Z",
            "threadId":"history-thread-a",
            "resourceId":"local",
            "type":"text"
        })
    );

    let (status, second_page) = read("/api/agent-controller/code/sessions/history-session-a/threads/history-thread-a/messages?page=1&perPage=2").await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(second_page["total"], json!(3));
    assert_eq!(second_page["page"], json!(1));
    assert_eq!(second_page["perPage"], json!(2));
    assert_eq!(second_page["hasMore"], json!(false));
    assert_eq!(second_page["messages"][0]["id"], json!("history-a-1"));

    let (status, all) = read("/api/agent-controller/code/sessions/history-session-a/threads/history-thread-a/messages?perPage=false").await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(all["perPage"], false);
    assert_eq!(all["messages"][0], first_page["messages"][0]);
    assert_eq!(all["messages"][2], second_page["messages"][0]);
    let (status, distant) = read("/api/agent-controller/code/sessions/history-session-a/threads/history-thread-a/messages?perPage=1&page=9007199254740991").await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(distant["total"], 3);
    assert_eq!(distant["messages"], json!([]));
    for path in [
        "/api/agent-controller/code/sessions/history-session-a/threads/history-thread-a/messages?perPage=x",
        "/api/agent-controller/code/sessions/history-session-a/threads/history-thread-a/messages?page=-1",
    ] {
        let (status, invalid) = read(path).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{invalid}");
    }

    let (status, denied) = read(
        "/api/agent-controller/code/sessions/history-session-a/threads/history-thread-b/messages",
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(denied, json!({"error":"Thread not found"}));
    Ok(())
}
