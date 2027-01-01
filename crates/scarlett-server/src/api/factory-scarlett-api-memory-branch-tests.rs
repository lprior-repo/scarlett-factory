use axum::{Router, body::{Body, to_bytes}, http::{Method, StatusCode}};
use replay_db_rs::{ReplayDb, ToolPaths};
use serde_json::{Value, json};
use sqlx::PgPool;
use std::{error::Error, sync::Arc};
use tokio::sync::{Notify, watch};
use tower::ServiceExt;

async fn fixture() -> Result<(Router, PgPool), Box<dyn Error + Send + Sync>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let storage = crate::units::factory_scarlett_api_agent_controller::test_support::storage_at(&db.url());
    crate::fresh_schema::ensure_public_schema(&mut *storage.pool.acquire().await?).await?;
    let (stop, stopped) = watch::channel(false);
    let runtime = crate::units::DispatchRuntime::new(storage.pool.clone(), stopped);
    let router = crate::units::router(storage, Arc::default(), Arc::new(Notify::new()), crate::units::Original::Disabled, runtime);
    let pool = PgPool::connect(&db.url()).await?;
    Ok((router, pool))
}

async fn seed_thread(pool: &PgPool, id: &str, resource: &str) -> Result<(), Box<dyn Error + Send + Sync>> {
    sqlx::query(r#"INSERT INTO scarlett_threads (id, "resourceId", title, metadata, "createdAt", "updatedAt", "createdAtZ", "updatedAtZ") VALUES ($1, $2, 'fixture', '{}'::jsonb, NOW(), NOW(), NOW(), NOW())"#).bind(id).bind(resource).execute(pool).await?;
    Ok(())
}

async fn seed_message(pool: &PgPool, id: &str, thread_id: &str, resource: &str, created_at: &str) -> Result<(), Box<dyn Error + Send + Sync>> {
    sqlx::query(r#"INSERT INTO scarlett_messages (id, thread_id, content, role, type, "createdAt", "createdAtZ", "resourceId") VALUES ($1, $2, '"hello"', 'assistant', 'v2', $3::timestamptz AT TIME ZONE 'UTC', $3::timestamptz, $4)"#).bind(id).bind(thread_id).bind(created_at).bind(resource).execute(pool).await?;
    Ok(())
}

async fn request(router: &Router, method: Method, path: &str, body: Value) -> Result<(StatusCode, Value), Box<dyn Error + Send + Sync>> {
    let response = router.clone().oneshot(axum::http::Request::builder().method(method).uri(path).header("host", "localhost").header("origin", "http://localhost").header("content-type", "application/json").body(Body::from(body.to_string()))?).await?;
    let status = response.status();
    let bytes = to_bytes(response.into_body(), 65_536).await?;
    Ok((status, serde_json::from_slice(&bytes)?))
}

#[tokio::test]
async fn branch_of_branch_and_missing_point() -> Result<(), Box<dyn Error + Send + Sync>> {
    let (router, pool) = fixture().await?;
    seed_thread(&pool, "t1", "r1").await?;
    seed_message(&pool, "m1", "t1", "r1", "2026-01-01T00:00:00Z").await?;
    seed_message(&pool, "m2", "t1", "r1", "2026-01-01T00:01:00Z").await?;
    let (status, body) = request(&router, Method::POST, "/api/memory/threads/t1/branch?agentId=code-agent", json!({"branchPointMessageId":"m1"})).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let child = body["thread"]["id"].as_str().unwrap().to_owned();
    assert_eq!(body["branch"]["parentThreadId"], json!("t1"));
    let (status, body) = request(&router, Method::GET, &format!("/api/memory/threads/{child}/parent?agentId=code-agent"), json!({})).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["id"], json!("t1"));
    let (status, body) = request(&router, Method::GET, &format!("/api/memory/threads/{child}/branch-history?agentId=code-agent"), json!({})).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["history"].as_array().unwrap().len(), 2);
    let (status, _) = request(&router, Method::POST, "/api/memory/threads/t1/branch?agentId=code-agent", json!({"branchPointMessageId":"missing"})).await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    Ok(())
}

#[tokio::test]
async fn network_alias_threads_list() -> Result<(), Box<dyn Error + Send + Sync>> {
    let (router, pool) = fixture().await?;
    seed_thread(&pool, "t1", "r1").await?;
    let (status, body) = request(&router, Method::GET, "/api/memory/network/threads?agentId=code-agent", json!({})).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["threads"].as_array().unwrap().len(), 1);
    Ok(())
}
