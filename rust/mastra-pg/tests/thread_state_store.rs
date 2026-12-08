//! Thread-state rows against a real PostgreSQL server, matching `ThreadStatePG` in `@mastra/pg`.
//!
//! Run with `SCARLETT_PG_TEST_URL=postgres://user:pass@127.0.0.1:PORT/db cargo test -- --ignored`.
//! The variable must be set: the test is `#[ignore]`d and fails loudly without it. Each run uses its own schema.

use std::error::Error;

use mastra_pg::thread_state::{delete_thread_state, get_thread_state, set_thread_state};
use serde_json::json;
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;

type TestResult = Result<(), Box<dyn Error>>;

const DDL: &str = "
CREATE TABLE mastra_thread_state (
    \"threadId\" text NOT NULL,
    \"type\" text NOT NULL,
    \"value\" jsonb,
    \"createdAt\" timestamp NOT NULL,
    \"updatedAt\" timestamp NOT NULL,
    \"createdAtZ\" timestamp with time zone NOT NULL,
    \"updatedAtZ\" timestamp with time zone NOT NULL,
    PRIMARY KEY (\"threadId\", \"type\")
);
";

async fn fresh_pool(schema: &str) -> Result<PgPool, Box<dyn Error>> {
    let url = std::env::var("SCARLETT_PG_TEST_URL")
        .map_err(|_| "SCARLETT_PG_TEST_URL must name a disposable PostgreSQL database")?;
    let admin = PgPool::connect(&url).await?;
    sqlx::query(&format!("DROP SCHEMA IF EXISTS {schema} CASCADE"))
        .execute(&admin)
        .await?;
    sqlx::query(&format!("CREATE SCHEMA {schema}"))
        .execute(&admin)
        .await?;
    admin.close().await;
    let search_path = schema.to_owned();
    let pool = PgPoolOptions::new()
        .max_connections(2)
        .after_connect(move |conn, _meta| {
            let search_path = search_path.clone();
            Box::pin(async move {
                sqlx::query(&format!("SET search_path TO {search_path}"))
                    .execute(conn)
                    .await?;
                Ok(())
            })
        })
        .connect(&url)
        .await?;
    sqlx::query(DDL).execute(&pool).await?;
    Ok(pool)
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_TEST_URL pointing at a disposable PostgreSQL database"]
async fn state_round_trips_overwrites_and_deletes_per_thread_and_type() -> TestResult {
    let pool = fresh_pool("thread_state_roundtrip").await?;
    let schema = "thread_state_roundtrip";

    assert_eq!(get_thread_state(&pool, schema, "t1", "goal").await?, None);

    set_thread_state(&pool, schema, "t1", "goal", &json!({"maxRuns": 3})).await?;
    assert_eq!(
        get_thread_state(&pool, schema, "t1", "goal").await?,
        Some(json!({"maxRuns": 3}))
    );

    set_thread_state(&pool, schema, "t1", "goal", &json!({"maxRuns": 9})).await?;
    assert_eq!(
        get_thread_state(&pool, schema, "t1", "goal").await?,
        Some(json!({"maxRuns": 9}))
    );

    set_thread_state(&pool, schema, "t1", "other", &json!("kept")).await?;
    assert_eq!(
        get_thread_state(&pool, schema, "t1", "other").await?,
        Some(json!("kept"))
    );
    assert_eq!(get_thread_state(&pool, schema, "t2", "goal").await?, None);

    delete_thread_state(&pool, schema, "t1", "goal").await?;
    assert_eq!(get_thread_state(&pool, schema, "t1", "goal").await?, None);
    assert_eq!(
        get_thread_state(&pool, schema, "t1", "other").await?,
        Some(json!("kept"))
    );
    delete_thread_state(&pool, schema, "t1", "goal").await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_TEST_URL pointing at a disposable PostgreSQL database"]
async fn stored_json_null_reads_as_absent_and_overwrite_keeps_created_at() -> TestResult {
    let pool = fresh_pool("thread_state_null_created").await?;
    let schema = "thread_state_null_created";

    set_thread_state(&pool, schema, "t1", "goal", &json!(null)).await?;
    assert_eq!(get_thread_state(&pool, schema, "t1", "goal").await?, None);

    set_thread_state(&pool, schema, "t1", "goal", &json!(1)).await?;
    let before: (String, String) = sqlx::query_as(
        "SELECT \"createdAt\"::text, \"updatedAt\"::text FROM mastra_thread_state WHERE \"threadId\" = 't1'",
    )
    .fetch_one(&pool)
    .await?;
    set_thread_state(&pool, schema, "t1", "goal", &json!(2)).await?;
    let after: (String, String) = sqlx::query_as(
        "SELECT \"createdAt\"::text, \"updatedAt\"::text FROM mastra_thread_state WHERE \"threadId\" = 't1'",
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(before.0, after.0, "createdAt is set on insert only");
    assert_eq!(
        get_thread_state(&pool, schema, "t1", "goal").await?,
        Some(json!(2))
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_TEST_URL pointing at a disposable PostgreSQL database"]
async fn invalid_schema_identifier_is_rejected_before_any_query() -> TestResult {
    let pool = fresh_pool("thread_state_schema_guard").await?;
    let err = get_thread_state(&pool, "public; DROP TABLE x", "t1", "goal")
        .await
        .err();
    assert!(err.is_some(), "a non-identifier schema must not reach SQL");
    Ok(())
}
