use axum::{
    body::Body,
    http::{HeaderMap, StatusCode},
    response::Response,
};
use serde_json::{Value, json};
use sqlx::{PgPool, Row};

use super::{ProjectReads, Registry, controller_not_found, malformed_json_body, native_json};
use crate::units::hono_decode_component;

const THREAD_RESOURCE_SQL: &str = r#"SELECT "resourceId" FROM scarlett_threads WHERE id = $1"#;

const THREAD_READ_SQL: &str = r#"SELECT "resourceId", COALESCE(metadata, '{}'::jsonb) AS metadata FROM scarlett_threads WHERE id = $1"#;

const OWNER_TRANSFER_SQL: &str = r#"WITH stamp AS (SELECT date_trunc('milliseconds', clock_timestamp()) AS at)
        UPDATE scarlett_threads SET metadata = (CASE WHEN jsonb_typeof(metadata) = 'object' THEN metadata ELSE '{}'::jsonb END) || $2::jsonb,
        "updatedAt" = at AT TIME ZONE 'UTC', "updatedAtZ" = at FROM stamp
        WHERE id = $1 AND "resourceId" = $3"#;

enum TransferError {
    ThreadNotFound,
    Storage(sqlx::Error),
}

pub(super) async fn handle(
    registry: &Registry,
    storage: &ProjectReads,
    controller_id: &str,
    session_id: &str,
    thread_id: &str,
    body: Body,
    headers: &HeaderMap,
) -> Response {
    let controller_id = hono_decode_component(controller_id);
    let session_id = hono_decode_component(session_id);
    let thread_id = hono_decode_component(thread_id);
    if let Some(response) = malformed_json_body(body, headers).await {
        return response;
    }
    if controller_id != "code" {
        return native_json(
            StatusCode::NOT_FOUND,
            controller_not_found(&controller_id),
            headers,
        );
    }
    match transfer(registry, &storage.pool, &session_id, &thread_id).await {
        Ok(()) => native_json(
            StatusCode::OK,
            json!({"ok": true, "ownerId": "local"}),
            headers,
        ),
        Err(TransferError::ThreadNotFound) => native_json(
            StatusCode::NOT_FOUND,
            json!({"error": "Thread not found"}),
            headers,
        ),
        Err(TransferError::Storage(error)) => {
            tracing::error!(%error, "controller thread owner transfer failed");
            native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error": "error transferring thread ownership"}),
                headers,
            )
        }
    }
}

async fn resolve_resource(
    registry: &Registry,
    pool: &PgPool,
    session_id: &str,
) -> Result<String, sqlx::Error> {
    if let Some(resource) = registry.resource_for(session_id).await {
        return Ok(resource);
    }
    let bound = stored_thread_resource(pool, session_id).await?;
    Ok(bound.flatten().unwrap_or_else(|| session_id.to_string()))
}

pub(super) async fn stored_thread_resource(
    pool: &PgPool,
    thread_id: &str,
) -> Result<Option<Option<String>>, sqlx::Error> {
    sqlx::query_scalar::<_, Option<String>>(THREAD_RESOURCE_SQL)
        .bind(thread_id)
        .fetch_optional(pool)
        .await
}

async fn transfer(
    registry: &Registry,
    pool: &PgPool,
    session_id: &str,
    thread_id: &str,
) -> Result<(), TransferError> {
    let resource = resolve_resource(registry, pool, session_id)
        .await
        .map_err(TransferError::Storage)?;
    let mut tx = pool.begin().await.map_err(TransferError::Storage)?;
    let row = sqlx::query(THREAD_READ_SQL)
        .bind(thread_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(TransferError::Storage)?;
    let Some(row) = row else {
        return Err(TransferError::ThreadNotFound);
    };
    let thread_resource: Option<String> =
        row.try_get("resourceId").map_err(TransferError::Storage)?;
    if thread_resource.as_deref() != Some(resource.as_str()) {
        return Err(TransferError::ThreadNotFound);
    }
    let metadata: Value = row.try_get("metadata").map_err(TransferError::Storage)?;
    if metadata.get("ownerId").and_then(Value::as_str) == Some("local") {
        tx.commit().await.map_err(TransferError::Storage)?;
        return Ok(());
    }
    let result = sqlx::query(OWNER_TRANSFER_SQL)
        .bind(thread_id)
        .bind(json!({"ownerId": "local"}))
        .bind(resource.as_str())
        .execute(&mut *tx)
        .await
        .map_err(TransferError::Storage)?;
    if result.rows_affected() == 0 {
        return Err(TransferError::ThreadNotFound);
    }
    tx.commit().await.map_err(TransferError::Storage)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::super::BODY_LIMIT;
    use super::super::test_support::{ensure_schema, registry, storage};
    use super::*;
    use axum::body::to_bytes;
    use axum::http::{HeaderMap, Method, Request};

    const PIN: &[u8] =
        include_bytes!("../../../../rust/parity/rust-controller-thread-owner-glm-original.json");

    fn rows() -> Vec<Value> {
        let pin: Value = serde_json::from_slice(PIN).expect("pin parses");
        pin["requests"].as_array().expect("requests").clone()
    }

    async fn replay(
        controller_id: &str,
        session_id: &str,
        thread_id: &str,
        body: &'static str,
    ) -> (u64, Value) {
        let request = Request::builder()
            .method(Method::POST)
            .uri("/api/agent-controller/x/sessions/y/threads/z/owner")
            .header("content-type", "application/json")
            .body(Body::from(body))
            .expect("request builds");
        let (parts, body) = request.into_parts();
        let response = handle(
            &registry(),
            &storage(),
            controller_id,
            session_id,
            thread_id,
            body,
            &parts.headers,
        )
        .await;
        let status = u64::from(response.status().as_u16());
        let bytes = to_bytes(response.into_body(), BODY_LIMIT)
            .await
            .expect("body reads");
        let value = serde_json::from_slice(&bytes).expect("json body");
        (status, value)
    }

    #[tokio::test]
    async fn failures_match_the_pinned_owner_transfer() {
        let rows = rows();
        let cases = [
            (
                "owner_unknown_controller",
                "unknown",
                "owner-glm-live",
                "owner-glm-t-same-org",
                "{}",
            ),
            (
                "owner_malformed_body",
                "code",
                "owner-glm-live",
                "owner-glm-t-malformed",
                "{",
            ),
            (
                "owner_malformed_unknown_controller",
                "unknown",
                "owner-glm-live",
                "owner-glm-t-nonexistent",
                "{",
            ),
        ];
        for (name, controller_id, session_id, thread_id, body) in cases {
            let row = rows
                .iter()
                .find(|row| row["name"] == name)
                .expect("pinned case");
            let (status, value) = replay(controller_id, session_id, thread_id, body).await;
            assert_eq!(status, row["status"].as_u64().expect("status"), "{name}");
            assert_eq!(value, row["body"], "{name}");
        }
    }

    #[tokio::test]
    async fn concurrent_resource_move_before_write_cannot_transfer_ownership() {
        ensure_schema().await;
        let toctou_storage = storage();
        let pool = &toctou_storage.pool;
        sqlx::query(
            r#"INSERT INTO scarlett_threads (id, "resourceId", title, metadata, "createdAt", "updatedAt")
               VALUES ('owner-toctou-thread', 'owner-toctou-res-a', 'Toctou synthetic', '{}'::jsonb, now(), now())
               ON CONFLICT (id) DO UPDATE SET "resourceId" = EXCLUDED."resourceId", metadata = '{}'::jsonb"#,
        )
        .execute(pool)
        .await
        .expect("seed thread");
        let mut mover = pool.begin().await.expect("mover transaction opens");
        sqlx::query(
            r#"UPDATE scarlett_threads SET "resourceId" = 'owner-toctou-res-b' WHERE id = 'owner-toctou-thread'"#,
        )
        .execute(&mut *mover)
        .await
        .expect("resource moved");
        let handler_registry = registry();
        let handler_storage = storage();
        let handler = tokio::spawn(async move {
            let mut headers = HeaderMap::new();
            headers.insert(
                axum::http::header::CONTENT_TYPE,
                "application/json".parse().expect("header parses"),
            );
            handle(
                &handler_registry,
                &handler_storage,
                "code",
                "owner-toctou-res-a",
                "owner-toctou-thread",
                Body::from("{}"),
                &headers,
            )
            .await
        });
        tokio::time::sleep(Duration::from_millis(300)).await;
        mover.commit().await.expect("move commits");
        let response = tokio::time::timeout(Duration::from_secs(10), handler)
            .await
            .expect("handler completes")
            .expect("handler task joins");
        assert_eq!(u64::from(response.status().as_u16()), 404);
        let metadata: Option<Value> = sqlx::query_scalar(
            r#"SELECT metadata FROM scarlett_threads WHERE id = 'owner-toctou-thread'"#,
        )
        .fetch_one(pool)
        .await
        .expect("thread row reads");
        let metadata = metadata.expect("thread survives");
        assert_ne!(
            metadata.get("ownerId").and_then(Value::as_str),
            Some("local"),
            "ownership must not land on a thread whose resource moved mid-flight"
        );
    }
}
