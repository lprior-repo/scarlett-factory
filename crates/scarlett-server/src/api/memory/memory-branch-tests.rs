use axum::{
    Extension, Router,
    body::{Body, to_bytes},
    http::{Method, StatusCode},
};
use replay_db_rs::{ReplayDb, ToolPaths};
use serde_json::{Value, json};
use sqlx::PgPool;
use std::error::Error;
use tokio::sync::watch;
use tower::ServiceExt;

const ORG: &str = "memory-branch-org";
const PROJECT: &str = "11111111-1111-1111-1111-111111111111";
const OTHER_PROJECT: &str = "22222222-2222-2222-2222-222222222222";

struct Fixture {
    router: Router,
    pool: PgPool,
    _stop: watch::Sender<bool>,
    _db: ReplayDb,
}

async fn fixture() -> Result<Fixture, Box<dyn Error + Send + Sync>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let storage = crate::units::agent_controller::test_support::storage_at(&db.url());
    crate::fresh_schema::ensure_public_schema(&mut *storage.pool.acquire().await?).await?;
    let (stop, _stopped) = watch::channel(false);
    let router = Router::new()
        .route("/api/memory/threads", axum::routing::any(super::handle))
        .route(
            "/api/memory/threads/{thread_id}",
            axum::routing::any(super::handle),
        )
        .route("/api/memory/{*path}", axum::routing::any(super::handle))
        .layer(Extension(storage));
    let pool = PgPool::connect(&db.url()).await?;
    Ok(Fixture {
        router,
        pool,
        _stop: stop,
        _db: db,
    })
}

async fn seed_thread(
    pool: &PgPool,
    id: &str,
    resource: &str,
) -> Result<(), Box<dyn Error + Send + Sync>> {
    sqlx::query(r#"INSERT INTO scarlett_threads (id, "resourceId", title, metadata, "createdAt", "updatedAt", "createdAtZ", "updatedAtZ", org_id, project_id) VALUES ($1, $2, 'fixture', '{}'::jsonb, NOW(), NOW(), NOW(), NOW(), $3, $4)"#).bind(id).bind(resource).bind(ORG).bind(uuid::Uuid::parse_str(PROJECT).unwrap()).execute(pool).await?;
    Ok(())
}

async fn seed_message(
    pool: &PgPool,
    id: &str,
    thread_id: &str,
    resource: &str,
    created_at: &str,
) -> Result<(), Box<dyn Error + Send + Sync>> {
    sqlx::query(r#"INSERT INTO scarlett_messages (id, thread_id, content, role, type, "createdAt", "createdAtZ", "resourceId", org_id, project_id) VALUES ($1, $2, '"hello"', 'assistant', 'v2', $3::timestamptz AT TIME ZONE 'UTC', $3::timestamptz, $4, $5, $6)"#).bind(id).bind(thread_id).bind(created_at).bind(resource).bind(ORG).bind(uuid::Uuid::parse_str(PROJECT).unwrap()).execute(pool).await?;
    Ok(())
}

async fn request(
    router: &Router,
    method: Method,
    path: &str,
    body: Value,
) -> Result<(StatusCode, Value), Box<dyn Error + Send + Sync>> {
    request_as(router, method, path, body, ORG, PROJECT).await
}

async fn request_as(
    router: &Router,
    method: Method,
    path: &str,
    body: Value,
    org: &str,
    project: &str,
) -> Result<(StatusCode, Value), Box<dyn Error + Send + Sync>> {
    let response = router
        .clone()
        .layer(Extension(super::scope_testing::principal(org, project)))
        .oneshot(
            axum::http::Request::builder()
                .extension(crate::connection_metadata::loopback())
                .method(method)
                .uri(path)
                .header("host", "localhost")
                .header("origin", "http://localhost")
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))?,
        )
        .await?;
    let status = response.status();
    let bytes = to_bytes(response.into_body(), 65_536).await?;
    let body = serde_json::from_slice(&bytes).map_err(|error| {
        format!(
            "{error} status={status} body={}",
            String::from_utf8_lossy(&bytes)
        )
    })?;
    Ok((status, body))
}

#[tokio::test]
async fn branch_of_branch_and_missing_point() -> Result<(), Box<dyn Error + Send + Sync>> {
    let fx = fixture().await?;
    let router = &fx.router;
    let pool = &fx.pool;
    seed_thread(&pool, "t1", "r1").await?;
    seed_message(&pool, "m1", "t1", "r1", "2026-01-01T00:00:00Z").await?;
    seed_message(&pool, "m2", "t1", "r1", "2026-01-01T00:01:00Z").await?;
    let (status, body) = request(
        &router,
        Method::POST,
        "/api/memory/threads/t1/branch?agentId=code-agent",
        json!({"branchPointMessageId":"m1"}),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let child = body["thread"]["id"].as_str().unwrap().to_owned();
    assert_eq!(body["branch"]["parentThreadId"], json!("t1"));
    let (status, body) = request(
        &router,
        Method::GET,
        &format!("/api/memory/threads/{child}/parent?agentId=code-agent"),
        json!({}),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["id"], json!("t1"));
    let (status, body) = request(
        &router,
        Method::GET,
        &format!("/api/memory/threads/{child}/branch-history?agentId=code-agent"),
        json!({}),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["history"].as_array().unwrap().len(), 2);
    let (status, _) = request(
        &router,
        Method::POST,
        "/api/memory/threads/t1/branch?agentId=code-agent",
        json!({"branchPointMessageId":"missing"}),
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    Ok(())
}

#[tokio::test]
async fn projects_cannot_read_or_mutate_each_others_threads()
-> Result<(), Box<dyn Error + Send + Sync>> {
    let fx = fixture().await?;
    seed_thread(&fx.pool, "t1", "r1").await?;
    seed_message(&fx.pool, "m1", "t1", "r1", "2026-01-01T00:00:00Z").await?;
    let other = ("memory-other-org", OTHER_PROJECT);
    let (status, body) = request_as(
        &fx.router,
        Method::GET,
        "/api/memory/threads/t1?agentId=code-agent",
        json!({}),
        other.0,
        other.1,
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    let (status, body) = request_as(
        &fx.router,
        Method::GET,
        "/api/memory/threads/t1/messages?agentId=code-agent",
        json!({}),
        other.0,
        other.1,
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    let (status, body) = request_as(
        &fx.router,
        Method::POST,
        "/api/memory/threads/t1/branch?agentId=code-agent",
        json!({"branchPointMessageId":"m1"}),
        other.0,
        other.1,
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    let (status, body) = request_as(
        &fx.router,
        Method::PATCH,
        "/api/memory/threads/t1?agentId=code-agent",
        json!({"title":"stolen"}),
        other.0,
        other.1,
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    let (status, body) = request_as(
        &fx.router,
        Method::POST,
        "/api/memory/messages/delete?agentId=code-agent",
        json!({"messageIds":["m1"]}),
        other.0,
        other.1,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = request(
        &fx.router,
        Method::GET,
        "/api/memory/threads/t1/messages?agentId=code-agent",
        json!({}),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["total"], 1);
    let (status, body) = request_as(
        &fx.router,
        Method::DELETE,
        "/api/memory/threads/t1?agentId=code-agent",
        json!({}),
        other.0,
        other.1,
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    let (status, body) = request(
        &fx.router,
        Method::GET,
        "/api/memory/threads/t1?agentId=code-agent",
        json!({}),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_ne!(body["title"], json!("stolen"));
    Ok(())
}

async fn child_count(pool: &PgPool, parent: &str) -> Result<i64, Box<dyn Error + Send + Sync>> {
    Ok(sqlx::query_scalar::<_, i64>(
        r#"SELECT COUNT(*) FROM scarlett_threads WHERE "parentThreadId"=$1 AND org_id=$2 AND project_id=$3"#,
    )
    .bind(parent)
    .bind(ORG)
    .bind(uuid::Uuid::parse_str(PROJECT)?)
    .fetch_one(pool)
    .await?)
}

#[tokio::test]
async fn successful_branch_leaves_exactly_one_child_thread()
-> Result<(), Box<dyn Error + Send + Sync>> {
    let fx = fixture().await?;
    seed_thread(&fx.pool, "t1", "r1").await?;
    seed_message(&fx.pool, "m1", "t1", "r1", "2026-01-01T00:00:00Z").await?;
    let (status, body) = request(
        &fx.router,
        Method::POST,
        "/api/memory/threads/t1/branch?agentId=code-agent",
        json!({"branchPointMessageId":"m1"}),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_ne!(body["thread"]["id"], json!("t1"));
    assert_eq!(child_count(&fx.pool, "t1").await?, 1);
    Ok(())
}

#[tokio::test]
async fn insert_branch_retries_after_forced_id_collision()
-> Result<(), Box<dyn Error + Send + Sync>> {
    let fx = fixture().await?;
    seed_thread(&fx.pool, "t1", "r1").await?;
    seed_message(&fx.pool, "m1", "t1", "r1", "2026-01-01T00:00:00Z").await?;
    let scope = scarlett_runtime::pg::memory_api::MemoryScope {
        org_id: ORG.to_owned(),
        project_id: uuid::Uuid::parse_str(PROJECT)?,
    };
    let point = json!({"id":"m1"});
    let tx = fx.pool.begin().await?;
    let (thread, _branch) = super::branch::insert_branch(
        tx,
        &scope,
        "t1",
        &point,
        chrono::DateTime::parse_from_rfc3339("2026-01-01T00:00:00Z")?.with_timezone(&chrono::Utc),
        "r1",
        "fixture",
        &json!({}),
        ["t1".to_owned(), "child-after-collision".to_owned()].into_iter(),
    )
    .await
    .map_err(|error| format!("insert_branch failed: {error:?}"))?;
    assert_eq!(thread["id"], json!("child-after-collision"));
    assert_eq!(child_count(&fx.pool, "t1").await?, 1);
    Ok(())
}

#[tokio::test]
async fn insert_branch_conflicts_after_five_id_collisions()
-> Result<(), Box<dyn Error + Send + Sync>> {
    let fx = fixture().await?;
    seed_thread(&fx.pool, "t1", "r1").await?;
    seed_thread(&fx.pool, "taken", "r1").await?;
    seed_message(&fx.pool, "m1", "t1", "r1", "2026-01-01T00:00:00Z").await?;
    let scope = scarlett_runtime::pg::memory_api::MemoryScope {
        org_id: ORG.to_owned(),
        project_id: uuid::Uuid::parse_str(PROJECT)?,
    };
    let error = super::branch::insert_branch(
        fx.pool.begin().await?,
        &scope,
        "t1",
        &json!({"id":"m1"}),
        chrono::DateTime::parse_from_rfc3339("2026-01-01T00:00:00Z")?.with_timezone(&chrono::Utc),
        "r1",
        "fixture",
        &json!({}),
        std::iter::repeat_with(|| "taken".to_owned()),
    )
    .await
    .err()
    .ok_or("five collisions must not create a branch")?;
    assert!(
        format!("{error:?}").contains("BRANCH_MUTATION_CONFLICT"),
        "{error:?}"
    );
    assert_eq!(child_count(&fx.pool, "t1").await?, 0);
    Ok(())
}

#[tokio::test]
async fn network_alias_deletes_only_requested_messages() -> Result<(), Box<dyn Error + Send + Sync>> {
    let fx = fixture().await?;
    seed_thread(&fx.pool, "message-thread", "r1").await?;
    seed_message(&fx.pool, "remove-one", "message-thread", "r1", "2026-01-01T00:00:00Z").await?;
    seed_message(&fx.pool, "keep-one", "message-thread", "r1", "2026-01-01T00:01:00Z").await?;
    seed_message(&fx.pool, "remove-two", "message-thread", "r1", "2026-01-01T00:02:00Z").await?;
    let (status, body) = request(&fx.router, Method::POST, "/api/memory/network/messages/delete?agentId=code-agent", json!({"messageIds":["remove-one", "remove-two"]})).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let remaining: Vec<String> = sqlx::query_scalar("SELECT id FROM scarlett_messages WHERE thread_id = $1 AND org_id = $2 AND project_id = $3 ORDER BY id")
        .bind("message-thread").bind(ORG).bind(uuid::Uuid::parse_str(PROJECT)?)
        .fetch_all(&fx.pool).await?;
    assert_eq!(remaining, vec!["keep-one"]);
    Ok(())
}

#[tokio::test]
async fn network_alias_deletes_only_the_selected_thread() -> Result<(), Box<dyn Error + Send + Sync>> {
    let fx = fixture().await?;
    seed_thread(&fx.pool, "selected", "r1").await?;
    seed_thread(&fx.pool, "neighbor", "r1").await?;
    let (status, body) = request(&fx.router, Method::DELETE, "/api/memory/network/threads/selected?agentId=code-agent", json!({})).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, _) = request(&fx.router, Method::GET, "/api/memory/threads/selected?agentId=code-agent", json!({})).await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, body) = request(&fx.router, Method::GET, "/api/memory/threads/neighbor?agentId=code-agent", json!({})).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    Ok(())
}

#[tokio::test]
async fn network_alias_saves_messages_in_submission_order() -> Result<(), Box<dyn Error + Send + Sync>> {
    let fx = fixture().await?;
    seed_thread(&fx.pool, "ordered-thread", "r1").await?;
    let messages = json!([
        {"id":"z-first", "threadId":"ordered-thread", "resourceId":"r1", "role":"user", "content":"first"},
        {"id":"a-second", "threadId":"ordered-thread", "resourceId":"r1", "role":"assistant", "content":"second"}
    ]);
    let (status, body) = request(&fx.router, Method::POST,
        "/api/memory/network/save-messages?agentId=code-agent", json!({"messages":messages})).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = request(&fx.router, Method::GET,
        "/api/memory/network/threads/ordered-thread/messages?agentId=code-agent", json!({})).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let messages = body["messages"].as_array().ok_or("missing messages")?;
    let ids: Vec<_> = messages.iter().filter_map(|message| message["id"].as_str()).collect();
    assert_eq!(ids, ["z-first", "a-second"]);
    Ok(())
}

#[tokio::test]
async fn network_alias_threads_list() -> Result<(), Box<dyn Error + Send + Sync>> {
    let fx = fixture().await?;
    let router = &fx.router;
    let pool = &fx.pool;
    seed_thread(&pool, "t1", "r1").await?;
    let (status, body) = request(
        &router,
        Method::GET,
        "/api/memory/network/threads?agentId=code-agent",
        json!({}),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["threads"].as_array().unwrap().len(), 1);
    Ok(())
}
