use std::error::Error;

use axum::{body::to_bytes, http::HeaderMap, http::StatusCode};
use replay_db_rs::{ReplayDb, ToolPaths};
use serde_json::Value;
use sqlx::PgPool;

use super::{STORED_AGENT_PAGE_SIZE, collection};

type TestError = Box<dyn Error + Send + Sync>;

async fn fixture() -> Result<(ReplayDb, PgPool), TestError> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let storage = crate::units::factory_scarlett_api_agent_controller::test_support::storage_at(&db.url());
    crate::fresh_schema::ensure_public_schema(&mut *storage.pool.acquire().await?).await?;
    Ok((db, storage.pool))
}

async fn seed(pool: &PgPool, count: i32) -> Result<(), TestError> {
    sqlx::query(
        "INSERT INTO scarlett_agents (id,status,\"authorId\",visibility,\"createdAt\",\"updatedAt\") SELECT 'stored-list-' || lpad(i::text,3,'0'),'published','local','private',TIMESTAMP '2024-01-01 00:00:00' + i * INTERVAL '1 second',TIMESTAMP '2024-01-01 00:00:00' + i * INTERVAL '1 second' FROM generate_series(1,$1) AS i",
    )
    .bind(count)
    .execute(pool)
    .await?;
    sqlx::query(
        "INSERT INTO scarlett_agents (id,status,\"authorId\",visibility,\"createdAt\",\"updatedAt\") VALUES ('stored-list-draft','draft','local','private',TIMESTAMP '2024-01-02',TIMESTAMP '2024-01-02'),('stored-list-foreign','published','another-user','private',TIMESTAMP '2024-01-03',TIMESTAMP '2024-01-03'),('code-agent','published','local','private',TIMESTAMP '2024-01-04',TIMESTAMP '2024-01-04')",
    )
    .execute(pool)
    .await?;
    Ok(())
}

async fn listing(pool: &PgPool) -> Result<Value, TestError> {
    let response = collection(pool, &HeaderMap::new()).await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), 1_048_576).await?;
    Ok(serde_json::from_slice(&body)?)
}

#[tokio::test]
async fn stored_agent_list_is_bounded_ordered_and_counts_only_eligible_agents() -> Result<(), TestError> {
    let (_db, pool) = fixture().await?;

    seed(&pool, 0).await?;
    let empty = listing(&pool).await?;
    assert_eq!(empty["agents"].as_array().map(Vec::len), Some(0));
    assert_eq!(empty["total"], 0);
    assert_eq!(empty["hasMore"], false);

    sqlx::query("TRUNCATE scarlett_agents CASCADE").execute(&pool).await?;
    seed(&pool, STORED_AGENT_PAGE_SIZE as i32).await?;
    let exact_page = listing(&pool).await?;
    assert_eq!(exact_page["agents"].as_array().map(Vec::len), Some(100));
    assert_eq!(exact_page["total"], 100);
    assert_eq!(exact_page["agents"][0]["id"], "stored-list-100");
    assert_eq!(exact_page["agents"][99]["id"], "stored-list-001");
    assert_eq!(exact_page["hasMore"], false);

    sqlx::query("TRUNCATE scarlett_agents CASCADE").execute(&pool).await?;
    seed(&pool, STORED_AGENT_PAGE_SIZE as i32 + 1).await?;
    let over_page = listing(&pool).await?;
    assert_eq!(over_page["agents"].as_array().map(Vec::len), Some(100));
    assert_eq!(over_page["total"], 101);
    assert_eq!(over_page["agents"][0]["id"], "stored-list-101");
    assert_eq!(over_page["agents"][99]["id"], "stored-list-002");
    assert_eq!(over_page["hasMore"], true);
    Ok(())
}
