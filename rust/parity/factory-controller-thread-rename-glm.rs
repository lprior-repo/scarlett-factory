use std::sync::Arc;

use axum::{
    http::{HeaderMap, StatusCode, header},
    response::Response,
};
use serde_json::{Value, json};
use sqlx::PgPool;

use super::lifecycle::{BindOutcome, CreateError};
use super::stream::Events;
use super::{
    ProjectReads, Registry, controller_not_found, json_kind, native_json, session_not_started,
    stream,
};
use crate::units::{
    factory_session_reads::guarded_session_resource_with_live, hono_decode_component,
};
use mastra_contracts::v8_json_diagnostic::json_parse_error;

const RENAME_THREAD_SQL: &str = r#"WITH stamp AS (SELECT date_trunc('milliseconds', clock_timestamp()) AS at)
    UPDATE mastra_threads SET title = $3,
        metadata = (CASE WHEN jsonb_typeof(metadata) = 'object' THEN metadata ELSE '{}'::jsonb END) || '{"titlePinned":true}'::jsonb,
        "updatedAt" = at AT TIME ZONE 'UTC', "updatedAtZ" = at FROM stamp WHERE id = $1 AND "resourceId" = $2
    RETURNING id"#;

pub(super) async fn handle(
    storage: &ProjectReads,
    registry: &Registry,
    controller_id: &str,
    session_id: &str,
    thread_id: &str,
    raw_body: Option<&[u8]>,
    headers: &HeaderMap,
) -> Response {
    let session = hono_decode_component(session_id);
    let thread = hono_decode_component(thread_id);
    let live_resource = registry.resource_for(&session).await;
    match guarded_session_resource_with_live(
        &storage.pool,
        &session,
        integrations(storage),
        live_resource.as_deref(),
    )
    .await
    {
        Ok(Some(_)) => {}
        Ok(None) => {
            return native_json(
                StatusCode::NOT_FOUND,
                json!({"error":"Session not found"}),
                headers,
            );
        }
        Err(error) => return failed(error, headers),
    }
    let title = match body_title(raw_body, headers) {
        Ok(title) => title,
        Err(response) => return response,
    };
    let controller = hono_decode_component(controller_id);
    if controller != "code" {
        return native_json(
            StatusCode::NOT_FOUND,
            controller_not_found(&controller),
            headers,
        );
    }
    match registry.bind_thread(storage, &session, &thread).await {
        Ok(BindOutcome::NotStarted) => native_json(
            StatusCode::NOT_FOUND,
            session_not_started(&session),
            headers,
        ),
        Ok(BindOutcome::Bound { resource, events }) => {
            rename_and_publish(storage, &thread, &resource, &title, &events, headers).await
        }
        Ok(BindOutcome::Switched {
            resource,
            previous,
            events,
        }) => {
            if let Some(events) = &events {
                stream::publish_model_events(
                    events,
                    [
                        json!({"type":"thread_changed","threadId":&thread,"previousThreadId":&previous}),
                    ],
                );
            }
            rename_and_publish(storage, &thread, &resource, &title, &events, headers).await
        }
        Err(error) => match error {
            CreateError::Denied => native_json(
                StatusCode::NOT_FOUND,
                json!({"error":"Session not found"}),
                headers,
            ),
            CreateError::Database(db_error) => {
                tracing::error!(%db_error, "controller thread rename failed");
                native_json(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    json!({"error":"error renaming controller thread"}),
                    headers,
                )
            }
            other => native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":other.to_string()}),
                headers,
            ),
        },
    }
}

async fn rename_and_publish(
    storage: &ProjectReads,
    thread: &str,
    resource: &str,
    title: &str,
    events: &Option<Arc<Events>>,
    headers: &HeaderMap,
) -> Response {
    match rename_thread(&storage.pool, thread, resource, title).await {
        Ok(true) => {
            if let Some(events) = events {
                stream::publish_model_events(
                    events,
                    [json!({"type":"thread_title_updated","threadId":thread,"title":title})],
                );
            }
            native_json(StatusCode::OK, json!({"ok":true}), headers)
        }
        Ok(false) => native_json(StatusCode::OK, json!({"ok":true}), headers),
        Err(error) => failed(error, headers),
    }
}

async fn rename_thread(
    pool: &PgPool,
    thread: &str,
    resource: &str,
    title: &str,
) -> Result<bool, sqlx::Error> {
    let row = sqlx::query_scalar::<_, String>(RENAME_THREAD_SQL)
        .bind(thread)
        .bind(resource)
        .bind(title)
        .fetch_optional(pool)
        .await?;
    Ok(row.is_some())
}

fn body_title(raw_body: Option<&[u8]>, headers: &HeaderMap) -> Result<String, Response> {
    let Some(bytes) = raw_body else {
        return Err(invalid_body("root", "object", "undefined", headers));
    };
    let content_type = headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default();
    if !content_type.contains("application/json") {
        return Err(invalid_body("root", "object", "undefined", headers));
    }
    let text = String::from_utf8_lossy(bytes);
    if text.trim().is_empty() {
        return Err(invalid_body("root", "object", "undefined", headers));
    }
    let value = match serde_json::from_slice::<Value>(bytes) {
        Ok(value) => value,
        Err(error) => {
            let message = json_parse_error(&text).unwrap_or_else(|| error.to_string());
            return Err(native_json(
                StatusCode::BAD_REQUEST,
                json!({"error":"Invalid request body","issues":[{"field":"body","message":message}]}),
                headers,
            ));
        }
    };
    let Some(request) = value.as_object() else {
        return Err(invalid_body("root", "object", json_kind(&value), headers));
    };
    match request.get("title") {
        Some(Value::String(title)) => Ok(title.clone()),
        Some(other) => Err(invalid_body("title", "string", json_kind(other), headers)),
        None => Err(invalid_body("title", "string", "undefined", headers)),
    }
}

fn invalid_body(field: &str, expected: &str, received: &str, headers: &HeaderMap) -> Response {
    native_json(
        StatusCode::BAD_REQUEST,
        json!({"error":"Invalid request body","issues":[{"field":field,"message":format!("Invalid input: expected {expected}, received {received}")}]}),
        headers,
    )
}

fn failed(error: sqlx::Error, headers: &HeaderMap) -> Response {
    tracing::error!(%error, "controller thread rename failed");
    native_json(
        StatusCode::INTERNAL_SERVER_ERROR,
        json!({"error":"error renaming controller thread"}),
        headers,
    )
}

fn integrations(storage: &ProjectReads) -> &'static [&'static str] {
    if storage.integrations.contains(&"gitlab") {
        &["github", "gitlab"][..]
    } else {
        &["github"][..]
    }
}

#[cfg(test)]
mod tests {
    use super::super::BODY_LIMIT;
    use super::*;
    use axum::{
        body::{Body, to_bytes},
        http::{Method, Request},
    };

    const PIN: &[u8] = include_bytes!("factory-controller-thread-rename-glm-original.json");

    fn rows() -> Vec<Value> {
        let pin: Value = serde_json::from_slice(PIN).expect("pin parses");
        pin["requests"].as_array().expect("requests").clone()
    }

    fn registry() -> Registry {
        let (_shutdown, receiver) = tokio::sync::watch::channel(false);
        Registry::new(receiver)
    }

    fn storage() -> ProjectReads {
        let database_url = std::env::var("DATABASE_URL").unwrap_or_else(|_| {
            "postgres://factory:factory@127.0.0.1:54339/scarlett_rust_parity".to_owned()
        });
        ProjectReads {
            pool: sqlx::PgPool::connect_lazy(&database_url).expect("lazy pool"),
            split_window: crate::units::SplitWindow::default(),
            integrations: &[],
            session_repository_registered: false,
            version_control_configured: false,
            sessions: std::sync::Arc::new(dev::session_runtime::test_registry()),
            native_features: false,
            mcp_configuration: None,
            absent_integration_status: false,
            cold_session_integrations: None,
            cold_run_queue: false,
            sandbox_env_key: crate::units::SandboxEnvKey::from_config(
                "AQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQE=",
            )
            .expect("synthetic key"),
            cold_model_catalog: false,
            catalog_state: crate::catalog_environment::CatalogState::Unavailable,
            provider_check_client: reqwest::Client::new(),
            gitlab: None,
            github_webhook_secret: String::new(),
            github_app: None,
            gitlab_webhook_secret: String::new(),
            local_factory_settings: false,
            integrations_readiness: crate::units::IntegrationReadiness::new(
                sqlx::PgPool::connect_lazy(&database_url).expect("lazy pool"),
                crate::units::SandboxEnvKey::from_config(
                    "AQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQE=",
                )
                .expect("synthetic key"),
            ),
            run_slots: factory_dispatcher::slots::SlotsLedger::new(),
            dispatch_limits: mastra_contracts::factory_dispatch_policy::DispatchLimits::new(
                Some(8.0),
                Some(2.0),
            ),
        }
    }

    async fn seed(pool: &PgPool) {
        for (id, resource, title) in [
            ("thread-rename-live", "local", "Synthetic live"),
            ("thread-rename-foreign", "local", "Foreign synthetic"),
            (
                "thread-rename-unowned",
                "other-resource",
                "Unowned synthetic",
            ),
            (
                "thread-rename-unreachable",
                "unreachable-synthetic",
                "Unreachable synthetic",
            ),
        ] {
            sqlx::query(
                r#"INSERT INTO mastra_threads (id,"resourceId",title,metadata,"createdAt","updatedAt")
                   VALUES ($1,$2,$3,'{}'::jsonb,now(),now()) ON CONFLICT (id) DO NOTHING"#,
            )
            .bind(id)
            .bind(resource)
            .bind(title)
            .execute(pool)
            .await
            .expect("seed thread");
        }
    }

    async fn replay(
        controller_id: &str,
        session_id: &str,
        thread_id: &str,
        body: &'static str,
        content_type: &'static str,
    ) -> (u64, Value) {
        let raw_body = body.as_bytes();
        let request = Request::builder()
            .method(Method::PUT)
            .uri("/api/agent-controller/x/sessions/y/threads/z")
            .header("content-type", content_type)
            .body(Body::from(body))
            .expect("request builds");
        let (parts, _) = request.into_parts();
        let response = handle(
            &storage(),
            &registry(),
            controller_id,
            session_id,
            thread_id,
            Some(raw_body),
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
    #[ignore]
    async fn replay_captured_thread_rename_receipts() {
        let storage = storage();
        seed(&storage.pool).await;
        let rows = rows();
        let cases: [(&str, &str, &str, &str, &str, &str); 23] = [
            (
                "rename-own",
                "code",
                "thread-rename-live",
                "thread-rename-live",
                r#"{"title":"Renamed live"}"#,
                "application/json",
            ),
            (
                "rename-foreign-1",
                "code",
                "thread-rename-live",
                "thread-rename-foreign",
                r#"{"title":"Renamed foreign"}"#,
                "application/json",
            ),
            (
                "rename-foreign-2",
                "code",
                "thread-rename-live",
                "thread-rename-foreign",
                r#"{"title":"Renamed foreign 2"}"#,
                "application/json",
            ),
            (
                "title-missing",
                "code",
                "thread-rename-live",
                "thread-rename-live",
                "{}",
                "application/json",
            ),
            (
                "title-null",
                "code",
                "thread-rename-live",
                "thread-rename-live",
                r#"{"title":null}"#,
                "application/json",
            ),
            (
                "title-number",
                "code",
                "thread-rename-live",
                "thread-rename-live",
                r#"{"title":17}"#,
                "application/json",
            ),
            (
                "title-boolean",
                "code",
                "thread-rename-live",
                "thread-rename-live",
                r#"{"title":true}"#,
                "application/json",
            ),
            (
                "title-array",
                "code",
                "thread-rename-live",
                "thread-rename-live",
                r#"{"title":["x"]}"#,
                "application/json",
            ),
            (
                "title-object",
                "code",
                "thread-rename-live",
                "thread-rename-live",
                r#"{"title":{}}"#,
                "application/json",
            ),
            (
                "root-null",
                "code",
                "thread-rename-live",
                "thread-rename-live",
                "null",
                "application/json",
            ),
            (
                "root-array",
                "code",
                "thread-rename-live",
                "thread-rename-live",
                "[]",
                "application/json",
            ),
            (
                "root-string",
                "code",
                "thread-rename-live",
                "thread-rename-live",
                "\"x\"",
                "application/json",
            ),
            (
                "root-number",
                "code",
                "thread-rename-live",
                "thread-rename-live",
                "17",
                "application/json",
            ),
            (
                "root-boolean",
                "code",
                "thread-rename-live",
                "thread-rename-live",
                "true",
                "application/json",
            ),
            (
                "malformed-json",
                "code",
                "thread-rename-live",
                "thread-rename-live",
                "{",
                "application/json",
            ),
            (
                "empty-body",
                "code",
                "thread-rename-live",
                "thread-rename-live",
                "",
                "application/json",
            ),
            (
                "plain-content-type",
                "code",
                "thread-rename-live",
                "thread-rename-live",
                "{",
                "text/plain",
            ),
            (
                "unknown-controller",
                "unknown",
                "thread-rename-live",
                "thread-rename-live",
                r#"{"title":"x"}"#,
                "application/json",
            ),
            (
                "unknown-thread",
                "code",
                "thread-rename-live",
                "thread-rename-ghost",
                r#"{"title":"x"}"#,
                "application/json",
            ),
            (
                "unowned-thread",
                "code",
                "thread-rename-live",
                "thread-rename-unowned",
                r#"{"title":"x"}"#,
                "application/json",
            ),
            (
                "never-started",
                "code",
                "thread-rename-never",
                "thread-rename-never",
                r#"{"title":"x"}"#,
                "application/json",
            ),
            (
                "unreachable-session",
                "code",
                "thread-rename-unreachable",
                "thread-rename-unreachable",
                r#"{"title":"x"}"#,
                "application/json",
            ),
            (
                "unreachable-malformed",
                "code",
                "thread-rename-unreachable",
                "thread-rename-unreachable",
                "{",
                "application/json",
            ),
        ];
        for (name, controller_id, session_id, thread_id, body, content_type) in cases {
            let row = rows
                .iter()
                .find(|row| row["name"] == name)
                .expect("pinned case");
            let (status, value) =
                replay(controller_id, session_id, thread_id, body, content_type).await;
            assert_eq!(status, row["status"].as_u64().expect("status"), "{name}");
            assert_eq!(value, row["body"], "{name}");
        }
    }
}
