//! Thread-state store against PostgreSQL. Run with
//! `SCARLETT_PG_TEST_URL=postgres://user:pass@127.0.0.1:PORT/db cargo test -- --ignored`.
//! The variable must be set: the test is `#[ignore]`d and fails loudly without it. Each run uses its own schema.

use std::error::Error;

use mastra_pg::thread_state::{ThreadStateStore, initialize_thread_state_in};
use serde_json::json;
use sqlx::{PgPool, postgres::PgPoolOptions};

type TestResult = Result<(), Box<dyn Error>>;

async fn fresh_store() -> Result<(PgPool, String, ThreadStateStore), Box<dyn Error>> {
    let url = std::env::var("SCARLETT_PG_TEST_URL")
        .map_err(|_| "SCARLETT_PG_TEST_URL must be set to run this ignored test")?;
    let pool = PgPoolOptions::new()
        .max_connections(2)
        .connect(&url)
        .await?;
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_nanos();
    let schema = format!("thread_state_{}_{nanos}", std::process::id());
    initialize_thread_state_in(&pool, &schema).await?;
    let store = ThreadStateStore::new(pool.clone(), &schema)?;
    Ok((pool, schema, store))
}

async fn drop_schema(pool: &PgPool, schema: &str) -> Result<(), sqlx::Error> {
    sqlx::query(&format!("DROP SCHEMA IF EXISTS \"{schema}\" CASCADE"))
        .execute(pool)
        .await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_TEST_URL"]
async fn missing_and_null_state_read_as_absent() -> TestResult {
    let (pool, schema, store) = fresh_store().await?;
    let outcome = async {
        assert_eq!(store.get_state("thread-a", "goal").await?, None);
        store.set_state("thread-a", "goal", &json!(null)).await?;
        assert_eq!(store.get_state("thread-a", "goal").await?, None);
        Ok::<(), Box<dyn Error>>(())
    }
    .await;
    drop_schema(&pool, &schema).await?;
    outcome
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_TEST_URL"]
async fn overwrite_replaces_value_and_keeps_created_at() -> TestResult {
    let (pool, schema, store) = fresh_store().await?;
    let outcome = async {
        store.set_state("thread-a", "goal", &json!({"objective": "first"})).await?;
        let created_before: (String,) = sqlx::query_as(&format!(
            "SELECT \"createdAt\"::text FROM \"{schema}\".\"mastra_thread_state\" WHERE \"threadId\" = 'thread-a'"
        ))
        .fetch_one(&pool)
        .await?;
        store.set_state("thread-a", "goal", &json!({"objective": "second"})).await?;
        assert_eq!(
            store.get_state("thread-a", "goal").await?,
            Some(json!({"objective": "second"}))
        );
        let created_after: (String,) = sqlx::query_as(&format!(
            "SELECT \"createdAt\"::text FROM \"{schema}\".\"mastra_thread_state\" WHERE \"threadId\" = 'thread-a'"
        ))
        .fetch_one(&pool)
        .await?;
        assert_eq!(created_before, created_after);
        Ok::<(), Box<dyn Error>>(())
    }
    .await;
    drop_schema(&pool, &schema).await?;
    outcome
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_TEST_URL"]
async fn state_is_keyed_by_thread_and_type() -> TestResult {
    let (pool, schema, store) = fresh_store().await?;
    let outcome = async {
        store
            .set_state("thread-a", "goal", &json!({"v": "g"}))
            .await?;
        store.set_state("thread-a", "task", &json!(["t"])).await?;
        store
            .set_state("thread-b", "goal", &json!({"v": "other"}))
            .await?;
        assert_eq!(
            store.get_state("thread-a", "goal").await?,
            Some(json!({"v": "g"}))
        );
        assert_eq!(
            store.get_state("thread-a", "task").await?,
            Some(json!(["t"]))
        );
        assert_eq!(
            store.get_state("thread-b", "goal").await?,
            Some(json!({"v": "other"}))
        );
        Ok::<(), Box<dyn Error>>(())
    }
    .await;
    drop_schema(&pool, &schema).await?;
    outcome
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_TEST_URL"]
async fn delete_removes_only_the_addressed_row() -> TestResult {
    let (pool, schema, store) = fresh_store().await?;
    let outcome = async {
        store
            .set_state("thread-a", "goal", &json!({"v": "g"}))
            .await?;
        store
            .set_state("thread-a", "task", &json!({"v": "t"}))
            .await?;
        store.delete_state("thread-a", "goal").await?;
        store.delete_state("thread-a", "goal").await?;
        assert_eq!(store.get_state("thread-a", "goal").await?, None);
        assert_eq!(
            store.get_state("thread-a", "task").await?,
            Some(json!({"v": "t"}))
        );
        Ok::<(), Box<dyn Error>>(())
    }
    .await;
    drop_schema(&pool, &schema).await?;
    outcome
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_TEST_URL"]
async fn jsonb_string_scalar_is_reparsed_as_json_text() -> TestResult {
    let (pool, schema, store) = fresh_store().await?;
    let outcome = async {
        store.set_state("thread-c", "goal", &json!("42")).await?;
        assert_eq!(store.get_state("thread-c", "goal").await?, Some(json!(42)));
        store.set_state("thread-c", "goal", &json!("g")).await?;
        assert!(store.get_state("thread-c", "goal").await.is_err());
        Ok::<(), Box<dyn Error>>(())
    }
    .await;
    drop_schema(&pool, &schema).await?;
    outcome
}
