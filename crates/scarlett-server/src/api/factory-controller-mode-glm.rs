use axum::{
    body::Body,
    http::{HeaderMap, StatusCode},
    response::Response,
};
use serde_json::{Value, json};
use sqlx::Row;

use super::{
    ProjectReads, Registry, controller_not_found, native_json, session_not_started, stream,
};
use crate::units::{
    factory_session_reads::guarded_session_resource_with_live, hono_decode_component,
};

const MODES: &[&str] = &["build"];

pub(super) async fn switch(
    registry: &Registry,
    storage: &ProjectReads,
    controller: &str,
    session_id: &str,
    body: Option<&Value>,
    headers: &HeaderMap,
) -> Response {
    let mode_id = body
        .and_then(|value| value.get("modeId"))
        .and_then(Value::as_str);
    let Some(mode_id) = mode_id else {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"Invalid request body","issues":[{"field":"modeId","message":"Invalid input: expected string, received undefined"}]}),
            headers,
        );
    };
    let controller = hono_decode_component(controller);
    if controller != "code" {
        return native_json(
            StatusCode::NOT_FOUND,
            controller_not_found(&controller),
            headers,
        );
    }
    let session_id = hono_decode_component(session_id);
    let live_resource = registry.resource_for(&session_id).await;
    let resource = match guarded_session_resource_with_live(
        &storage.pool,
        &session_id,
        storage.integrations,
        live_resource.as_deref(),
    )
    .await
    {
        Ok(Some(resource)) => resource,
        Ok(None) => {
            return native_json(
                StatusCode::NOT_FOUND,
                session_not_started(&session_id),
                headers,
            );
        }
        Err(_) => return storage_failure(headers),
    };
    let live_thread = registry.thread_for(&session_id).await;
    let thread_id = match live_thread.as_deref() {
        Some(thread) => thread,
        None => session_id.as_ref(),
    };
    let stored_thread =
        sqlx::query("SELECT 1 FROM scarlett_threads WHERE id = $1 AND \"resourceId\" = $2")
            .bind(thread_id)
            .bind(&resource)
            .fetch_optional(&storage.pool)
            .await;
    match stored_thread {
        Ok(Some(_)) => {}
        Ok(None) => {
            return native_json(
                StatusCode::NOT_FOUND,
                session_not_started(&session_id),
                headers,
            );
        }
        Err(_) => return storage_failure(headers),
    }
    if !MODES.contains(&mode_id) {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":format!("Mode not found: {mode_id}")}),
            headers,
        );
    }
    let changed = match persist_mode(&storage.pool, thread_id, &resource, mode_id).await {
        Ok(previous) => mode_event(mode_id, &previous),
        Err(sqlx::Error::RowNotFound) => {
            return native_json(
                StatusCode::NOT_FOUND,
                session_not_started(&session_id),
                headers,
            );
        }
        Err(_) => return storage_failure(headers),
    };
    match registry.open_stream(storage, &session_id).await {
        Ok(Some(events)) => stream::publish_model_events(&events, [changed]),
        Ok(None) => {}
        Err(error) => tracing::debug!(%error, "controller mode event unavailable"),
    }
    native_json(StatusCode::OK, acknowledgement(), headers)
}

pub(super) fn method_not_found() -> Response {
    let mut response = Response::new(Body::from("404 Not Found"));
    *response.status_mut() = StatusCode::NOT_FOUND;
    response
}

async fn persist_mode(
    pool: &sqlx::PgPool,
    thread_id: &str,
    resource: &str,
    mode_id: &str,
) -> Result<String, sqlx::Error> {
    let mut transaction = pool.begin().await?;
    let prior = sqlx::query(
        "SELECT metadata FROM scarlett_threads WHERE id = $1 AND \"resourceId\" = $2 FOR UPDATE",
    )
    .bind(thread_id)
    .bind(resource)
    .fetch_optional(&mut *transaction)
    .await?;
    let Some(prior) = prior else {
        return Err(sqlx::Error::RowNotFound);
    };
    let metadata: Value = prior
        .try_get::<Option<Value>, _>("metadata")?
        .unwrap_or(Value::Null);
    let previous = match metadata.get("currentModeId").and_then(Value::as_str) {
        Some(mode) => mode.to_owned(),
        None => "build".to_owned(),
    };
    sqlx::query(r#"WITH stamp AS (SELECT date_trunc('milliseconds', clock_timestamp()) AS at)
        UPDATE scarlett_threads SET metadata = (CASE WHEN jsonb_typeof(metadata) = 'object' THEN metadata ELSE '{}'::jsonb END) || $3::jsonb,
        "updatedAt" = at AT TIME ZONE 'UTC', "updatedAtZ" = at FROM stamp WHERE id = $1 AND "resourceId" = $2"#)
        .bind(thread_id)
        .bind(resource)
        .bind(json!({"currentModeId":mode_id}))
        .execute(&mut *transaction)
        .await?;
    transaction.commit().await?;
    Ok(previous)
}

fn mode_event(mode_id: &str, previous_mode_id: &str) -> Value {
    json!({"type":"mode_changed","modeId":mode_id,"previousModeId":previous_mode_id})
}

fn acknowledgement() -> Value {
    json!({"ok":true})
}

fn storage_failure(headers: &HeaderMap) -> Response {
    native_json(
        StatusCode::INTERNAL_SERVER_ERROR,
        json!({"error":"error switching controller mode"}),
        headers,
    )
}

#[cfg(test)]
mod tests {
    use std::{sync::Arc, time::Duration};

    use axum::{
        body::{Body, to_bytes},
        extract::State,
        http::{Method, Request},
    };
    use futures_util::StreamExt;
    use scarlett_runtime::live_sessions::live_runs::LiveRunRegistry;
    use serde_json::{Value, json};
    use tokio::time::timeout;

    use super::{acknowledgement, mode_event};

    async fn response(
        registry: &Arc<super::super::Registry>,
        live_runs: &Arc<LiveRunRegistry>,
        method: Method,
        path: &str,
        input: Option<Value>,
        origin: &str,
    ) -> axum::response::Response {
        let mut builder = Request::builder()
            .method(method)
            .uri(path)
            .header("host", "127.0.0.1:4127")
            .header("origin", origin);
        let body = match input {
            Some(value) => {
                builder = builder.header("content-type", "application/json");
                Body::from(serde_json::to_vec(&value).expect("request body serializes"))
            }
            None => Body::empty(),
        };
        let request = builder.body(body).expect("request builds");
        super::super::handle(
            State(crate::units::original::Original::Disabled),
            axum::Extension(super::super::test_support::storage()),
            axum::Extension(Arc::clone(registry)),
            axum::Extension(Arc::clone(live_runs)),
            request,
        )
        .await
    }
}
