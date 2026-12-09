use axum::{
    http::{HeaderMap, StatusCode},
    response::Response,
};
use serde_json::{Value, json};
use sqlx::PgPool;

use super::{
    ProjectReads, Registry, controller_not_found, native_json, session_not_started, stream,
};
use crate::units::{
    factory_session_reads::guarded_session_resource_with_live, hono_decode_component,
};

fn integrations(storage: &ProjectReads) -> &'static [&'static str] {
    if storage.integrations.contains(&"gitlab") {
        &["github", "gitlab"]
    } else {
        &["github"]
    }
}

const THREAD_OWNED_SQL: &str =
    r#"SELECT id FROM mastra_threads WHERE id = $1 AND "resourceId" = $2"#;

const THREAD_RESOURCE_SQL: &str = r#"SELECT "resourceId" FROM mastra_threads WHERE id = $1"#;

const SCOPED_THREAD_SQL: &str = r#"SELECT 1 FROM mastra_threads WHERE "resourceId" = $1
    AND NOT COALESCE(metadata @> '{"forkedSubagent":true}'::jsonb, false)
    LIMIT 1"#;

pub(super) async fn handle(
    registry: &Registry,
    storage: &ProjectReads,
    controller: &str,
    session_id: &str,
    body: Option<&Value>,
    headers: &HeaderMap,
) -> Response {
    let thread_id = body
        .and_then(|value| value.get("threadId"))
        .and_then(Value::as_str);
    let Some(thread_id) = thread_id else {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"Invalid request body","issues":[{"field":"threadId","message":"Invalid input: expected string, received undefined"}]}),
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
    match session_started(registry, &storage.pool, &session_id).await {
        Ok(true) => {}
        Ok(false) => {
            return native_json(
                StatusCode::NOT_FOUND,
                session_not_started(&session_id),
                headers,
            );
        }
        Err(_) => return storage_failure(headers),
    }

    let live_resource = registry.resource_for(&session_id).await;
    let resource = match guarded_session_resource_with_live(
        &storage.pool,
        &session_id,
        integrations(storage),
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
    if registry.thread_for(&session_id).await.as_deref() == Some(thread_id) {
        return native_json(StatusCode::OK, acknowledgement(), headers);
    }
    match thread_owned(&storage.pool, thread_id, &resource).await {
        Ok(true) => {}
        Ok(false) => {
            return native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":format!("Thread not found: {thread_id}")}),
                headers,
            );
        }
        Err(_) => return storage_failure(headers),
    }
    let previous = registry.set_thread(&session_id, thread_id).await;
    match registry.open_stream(storage, &session_id).await {
        Ok(Some(events)) => {
            let event =
                json!({"type":"thread_changed","threadId":thread_id,"previousThreadId":previous});
            stream::publish_model_events(&events, [event]);
        }
        Ok(None) => {}
        Err(error) => tracing::debug!(%error, "controller thread switch event unavailable"),
    }
    native_json(StatusCode::OK, acknowledgement(), headers)
}

async fn thread_owned(pool: &PgPool, thread_id: &str, resource: &str) -> Result<bool, sqlx::Error> {
    let id = sqlx::query_scalar::<_, String>(THREAD_OWNED_SQL)
        .bind(thread_id)
        .bind(resource)
        .fetch_optional(pool)
        .await?;
    Ok(id.is_some())
}

async fn session_started(
    registry: &Registry,
    pool: &PgPool,
    session_id: &str,
) -> Result<bool, sqlx::Error> {
    if registry.resource_for(session_id).await.is_some() {
        return Ok(true);
    }
    let bound = sqlx::query_scalar::<_, Option<String>>(THREAD_RESOURCE_SQL)
        .bind(session_id)
        .fetch_optional(pool)
        .await?;
    match bound {
        Some(resource) => Ok(resource.is_some()),
        None => Ok(sqlx::query_scalar::<_, i32>(SCOPED_THREAD_SQL)
            .bind(session_id)
            .fetch_optional(pool)
            .await?
            .is_some()),
    }
}

fn acknowledgement() -> Value {
    json!({"ok":true})
}

fn storage_failure(headers: &HeaderMap) -> Response {
    native_json(
        StatusCode::INTERNAL_SERVER_ERROR,
        json!({"error":"error switching controller thread"}),
        headers,
    )
}

#[cfg(test)]
mod tests {
    use serde_json::Value;

    use super::acknowledgement;

    const CAPTURE: &str = include_str!("rust-controller-thread-switch-glm-original.json");

    #[test]
    fn captured_thread_switch_matches_acknowledgement_and_writes_no_rows() {
        let capture: Value = serde_json::from_str(CAPTURE).unwrap();
        let request = capture["requests"]
            .as_array()
            .unwrap()
            .iter()
            .find(|request| request["name"] == "switch_success")
            .unwrap();
        assert_eq!(request["status"], 200);
        assert_eq!(acknowledgement(), request["body"]);
        assert_eq!(capture["before"], capture["after"]);
    }
}
