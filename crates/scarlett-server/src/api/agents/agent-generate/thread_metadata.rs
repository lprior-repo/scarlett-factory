use axum::{http::HeaderMap, response::Response};
use scarlett_runtime::pg::{memory_api::{self, MemoryScope}, scarlett_memory::MemoryError};
use serde_json::Value;
use sqlx::PgPool;

use super::completion::invalid_request;

fn prepared(thread: &Value) -> Result<Option<Value>, &'static str> {
    let Some(metadata) = thread.get("metadata") else {
        return Ok(None);
    };
    if !metadata.is_object() {
        return Err("Expected an object");
    }
    crate::units::memory::prepared_metadata(Some(metadata), None)
        .map_err(|_| "Thread metadata contains a reserved key")
}

pub(super) fn for_request(thread: &Value, headers: &HeaderMap) -> Result<Option<Value>, Response> {
    prepared(thread).map_err(|message| invalid_request(headers, "memory.thread.metadata", message))
}

pub(super) async fn ensure(
    pool: &PgPool,
    scope: &MemoryScope,
    thread: &str,
    resource: &str,
    metadata: Option<Value>,
) -> Result<bool, MemoryError> {
    let Some(metadata) = metadata else {
        return memory_api::ensure_thread(pool, scope, thread, resource).await;
    };
    let inserted = sqlx::query(
        r#"INSERT INTO scarlett_threads (id,"resourceId",title,metadata,"createdAt","createdAtZ","updatedAt","updatedAtZ",org_id,project_id)
           VALUES ($1,$2,'',$3,NOW(),NOW(),NOW(),NOW(),$4,$5) ON CONFLICT (id) DO NOTHING"#,
    )
    .bind(thread)
    .bind(resource)
    .bind(metadata)
    .bind(scope.org_id())
    .bind(scope.project_id())
    .execute(pool)
    .await?
    .rows_affected();
    Ok(inserted != 0 || memory_api::get_thread_resource(pool, scope, thread, resource).await?.is_some())
}
