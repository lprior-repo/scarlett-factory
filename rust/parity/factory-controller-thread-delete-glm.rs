use axum::{http::StatusCode, response::Response};
use serde_json::json;
use sqlx::PgPool;

use crate::units::factory_mastra_api_agent_controller::native_json;

#[derive(Debug, thiserror::Error)]
pub(super) enum DeleteError {
    #[error("Thread not found: {0}")]
    ThreadNotFound(String),
    #[error("error deleting controller thread")]
    Storage(#[from] sqlx::Error),
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Deleted {
    Active,
    Other,
}

pub(super) fn response(
    result: Result<Deleted, DeleteError>,
    headers: &axum::http::HeaderMap,
) -> Response {
    match result {
        Ok(_) => native_json(StatusCode::OK, json!({"ok":true}), headers),
        Err(DeleteError::ThreadNotFound(thread_id)) => native_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error":format!("Thread not found: {thread_id}")}),
            headers,
        ),
        Err(error) => {
            tracing::error!(%error, "controller thread delete storage failed");
            native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":"error deleting controller thread"}),
                headers,
            )
        }
    }
}

const VECTORS: &str = r#"SELECT c.relname FROM pg_class c
    JOIN pg_namespace n ON n.oid = c.relnamespace
    WHERE c.relkind = 'r' AND n.nspname = current_schema()
      AND (c.relname = 'memory_messages' OR c.relname LIKE 'memory_messages_%')
    ORDER BY c.relname"#;
const SCOPE: &str =
    r#"AND EXISTS (SELECT 1 FROM mastra_threads WHERE id = $1 AND "resourceId" = $2)"#;

pub(super) async fn delete_thread(
    pool: &PgPool,
    resource: &str,
    thread_id: &str,
    active_thread: Option<&str>,
) -> Result<Deleted, DeleteError> {
    let mut tx = pool.begin().await?;
    let owned = sqlx::query_scalar::<_, Option<String>>(
        r#"SELECT "resourceId" FROM mastra_threads
           WHERE id = $1 AND "resourceId" = $2 FOR UPDATE"#,
    )
    .bind(thread_id)
    .bind(resource)
    .fetch_optional(&mut *tx)
    .await?;
    if owned.is_none() {
        tx.rollback().await?;
        return Err(DeleteError::ThreadNotFound(thread_id.to_owned()));
    }
    let schema = sqlx::query_scalar::<_, String>("SELECT current_schema()")
        .fetch_one(&mut *tx)
        .await?;
    sqlx::query(&format!(
        "DELETE FROM mastra_messages WHERE thread_id = $1 {SCOPE}"
    ))
    .bind(thread_id)
    .bind(resource)
    .execute(&mut *tx)
    .await?;
    let tables = sqlx::query_scalar::<_, String>(VECTORS)
        .fetch_all(&mut *tx)
        .await?;
    for table in tables {
        let statement = format!(
            "DELETE FROM \"{schema}\".\"{table}\" WHERE metadata->>'thread_id' = $1 {SCOPE}"
        );
        sqlx::query(&statement)
            .bind(thread_id)
            .bind(resource)
            .execute(&mut *tx)
            .await?;
    }
    sqlx::query(r#"DELETE FROM mastra_threads WHERE id = $1 AND "resourceId" = $2"#)
        .bind(thread_id)
        .bind(resource)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(if active_thread == Some(thread_id) {
        Deleted::Active
    } else {
        Deleted::Other
    })
}
