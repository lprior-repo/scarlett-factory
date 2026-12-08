//! Thread resource transfer against a real PostgreSQL server, mirroring the original
//! `updateThreadResourceId` transaction: the thread row and its messages move together, the
//! unchanged-resource case is a no-op, and other threads keep their resource.
//!
//! Run with `SCARLETT_PG_TEST_URL=postgres://user:pass@127.0.0.1:PORT/db cargo test -- --ignored`.
//! Each run uses its own schema.

use std::error::Error;

use mastra_pg::thread_transfer::{ThreadTransfer, ThreadTransferError, update_thread_resource_id};
use sqlx::{PgPool, Row, postgres::PgPoolOptions};

type TestResult = Result<(), Box<dyn Error>>;

const DDL: &str = r#"
CREATE TABLE mastra_threads (
    id text PRIMARY KEY,
    "resourceId" text NOT NULL,
    title text,
    metadata json,
    "createdAt" timestamp NOT NULL DEFAULT now(),
    "updatedAt" timestamp NOT NULL DEFAULT now(),
    "createdAtZ" timestamptz,
    "updatedAtZ" timestamptz
);
CREATE TABLE mastra_messages (
    id text PRIMARY KEY,
    thread_id text NOT NULL,
    content text NOT NULL,
    role text NOT NULL,
    type text,
    "createdAt" timestamp NOT NULL DEFAULT now(),
    "resourceId" text,
    "createdAtZ" timestamptz
);
"#;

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

    let pool = PgPoolOptions::new()
        .max_connections(2)
        .after_connect({
            let schema = schema.to_owned();
            move |conn, _meta| {
                let schema = schema.clone();
                Box::pin(async move {
                    sqlx::query(&format!("SET search_path TO {schema}"))
                        .execute(&mut *conn)
                        .await?;
                    Ok(())
                })
            }
        })
        .connect(&url)
        .await?;
    sqlx::raw_sql(DDL).execute(&pool).await?;
    Ok(pool)
}

async fn seed(pool: &PgPool) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"INSERT INTO mastra_threads (id, "resourceId", title) VALUES
           ('t-moving', 'res-old', 'moving'), ('t-other', 'res-keep', 'other')"#,
    )
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO mastra_messages (id, thread_id, content, role, "resourceId") VALUES
           ('m1', 't-moving', 'a', 'user', 'res-old'),
           ('m2', 't-moving', 'b', 'assistant', 'res-old'),
           ('m3', 't-other', 'c', 'user', 'res-keep')"#,
    )
    .execute(pool)
    .await?;
    Ok(())
}

async fn resource_of_thread(pool: &PgPool, id: &str) -> Result<String, sqlx::Error> {
    sqlx::query_scalar(r#"SELECT "resourceId" FROM mastra_threads WHERE id = $1"#)
        .bind(id)
        .fetch_one(pool)
        .await
}

async fn message_resources(pool: &PgPool, thread_id: &str) -> Result<Vec<String>, sqlx::Error> {
    let rows =
        sqlx::query(r#"SELECT "resourceId" FROM mastra_messages WHERE thread_id = $1 ORDER BY id"#)
            .bind(thread_id)
            .fetch_all(pool)
            .await?;
    rows.iter().map(|row| row.try_get("resourceId")).collect()
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_TEST_URL pointing at a disposable PostgreSQL database"]
async fn moves_thread_and_its_messages_without_touching_other_threads() -> TestResult {
    let pool = fresh_pool("thread_transfer_moves").await?;
    seed(&pool).await?;

    let outcome = update_thread_resource_id(&pool, "t-moving", "res-new").await?;

    assert_eq!(outcome, ThreadTransfer::Moved);
    assert_eq!(resource_of_thread(&pool, "t-moving").await?, "res-new");
    assert_eq!(
        message_resources(&pool, "t-moving").await?,
        vec!["res-new", "res-new"]
    );
    assert_eq!(resource_of_thread(&pool, "t-other").await?, "res-keep");
    assert_eq!(message_resources(&pool, "t-other").await?, vec!["res-keep"]);
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_TEST_URL pointing at a disposable PostgreSQL database"]
async fn same_resource_is_a_no_op() -> TestResult {
    let pool = fresh_pool("thread_transfer_same").await?;
    seed(&pool).await?;

    let outcome = update_thread_resource_id(&pool, "t-moving", "res-old").await?;

    assert_eq!(outcome, ThreadTransfer::Unchanged);
    assert_eq!(
        message_resources(&pool, "t-moving").await?,
        vec!["res-old", "res-old"]
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_TEST_URL pointing at a disposable PostgreSQL database"]
async fn missing_thread_is_not_found_and_writes_nothing() -> TestResult {
    let pool = fresh_pool("thread_transfer_missing").await?;
    seed(&pool).await?;

    let Err(error) = update_thread_resource_id(&pool, "t-absent", "res-new").await else {
        return Err("missing thread must fail".into());
    };

    assert!(matches!(error, ThreadTransferError::NotFound(ref id) if id == "t-absent"));
    assert_eq!(resource_of_thread(&pool, "t-other").await?, "res-keep");
    Ok(())
}
