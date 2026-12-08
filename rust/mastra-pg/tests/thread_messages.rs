//! Thread user-message probe against a real PostgreSQL server. Each row shape the original's
//! `isUserAuthoredMessage` distinguishes gets one case: `user` rows, `user-message` and `user`
//! signals, a non-user signal, an assistant row, and a message on another thread.
//!
//! Runs against the disposable lab only (`tests/support`), via `rust/parity` lab script.

mod support;

use std::error::Error;

use mastra_pg::thread_messages::thread_has_user_message;
use sqlx::PgPool;

type TestResult = Result<(), Box<dyn Error>>;

const DDL: &str = r#"
DROP TABLE IF EXISTS mastra_messages;
CREATE TABLE mastra_messages (
    id text NOT NULL PRIMARY KEY,
    thread_id text NOT NULL,
    content text NOT NULL,
    role text NOT NULL,
    type text NOT NULL,
    "createdAt" timestamptz NOT NULL,
    "createdAtZ" text NOT NULL,
    "resourceId" text NOT NULL
);
"#;

async fn insert(pool: &PgPool, id: &str, thread: &str, role: &str, content: &str) -> TestResult {
    sqlx::query(
        r#"INSERT INTO mastra_messages (id, thread_id, content, role, type, "createdAt", "createdAtZ", "resourceId")
           VALUES ($1, $2, $3, $4, 'message', now(), '', 'res')"#,
    )
    .bind(id)
    .bind(thread)
    .bind(content)
    .bind(role)
    .execute(pool)
    .await?;
    Ok(())
}

async fn fixture() -> Result<PgPool, Box<dyn Error>> {
    let pool = support::pool().await?;
    sqlx::raw_sql(DDL).execute(&pool).await?;
    insert(
        &pool,
        "a1",
        "t-assistant",
        "assistant",
        r#"{"content":"hi"}"#,
    )
    .await?;
    insert(&pool, "u1", "t-user", "user", r#"{"content":"hello"}"#).await?;
    insert(
        &pool,
        "s1",
        "t-signal",
        "signal",
        r#"{"metadata":{"signal":{"type":"user-message"}}}"#,
    )
    .await?;
    insert(
        &pool,
        "s2",
        "t-steer",
        "signal",
        r#"{"metadata":{"signal":{"type":"user"}}}"#,
    )
    .await?;
    insert(
        &pool,
        "s3",
        "t-other-signal",
        "signal",
        r#"{"metadata":{"signal":{"type":"tool-result"}}}"#,
    )
    .await?;
    Ok(pool)
}

#[tokio::test]
async fn a_user_row_counts() -> TestResult {
    let pool = fixture().await?;
    assert!(thread_has_user_message(&pool, "t-user").await?);
    Ok(())
}

#[tokio::test]
async fn a_user_message_signal_counts() -> TestResult {
    let pool = fixture().await?;
    assert!(thread_has_user_message(&pool, "t-signal").await?);
    Ok(())
}

#[tokio::test]
async fn a_user_steer_signal_counts() -> TestResult {
    let pool = fixture().await?;
    assert!(thread_has_user_message(&pool, "t-steer").await?);
    Ok(())
}

#[tokio::test]
async fn a_non_user_signal_does_not_count() -> TestResult {
    let pool = fixture().await?;
    assert!(!thread_has_user_message(&pool, "t-other-signal").await?);
    Ok(())
}

#[tokio::test]
async fn an_assistant_only_thread_does_not_count() -> TestResult {
    let pool = fixture().await?;
    assert!(!thread_has_user_message(&pool, "t-assistant").await?);
    Ok(())
}

#[tokio::test]
async fn a_missing_thread_does_not_count() -> TestResult {
    let pool = fixture().await?;
    assert!(!thread_has_user_message(&pool, "t-absent").await?);
    Ok(())
}
