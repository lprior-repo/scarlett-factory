use axum::{
    body::{Body, to_bytes},
    http::{HeaderMap, StatusCode, header},
    response::Response,
};
use serde_json::{Value, json};
use sqlx::{PgPool, Row};

use super::{BODY_LIMIT, ProjectReads, Registry, controller_not_found, native_json};
use crate::units::hono_decode_component;
use mastra_contracts::v8_json_diagnostic::json_parse_error;

const THREAD_RESOURCE_SQL: &str = r#"SELECT "resourceId" FROM mastra_threads WHERE id = $1"#;

const THREAD_READ_SQL: &str = r#"SELECT "resourceId", COALESCE(metadata, '{}'::jsonb) AS metadata FROM mastra_threads WHERE id = $1"#;

const OWNER_TRANSFER_SQL: &str = r#"WITH stamp AS (SELECT date_trunc('milliseconds', clock_timestamp()) AS at)
        UPDATE mastra_threads SET metadata = (CASE WHEN jsonb_typeof(metadata) = 'object' THEN metadata ELSE '{}'::jsonb END) || $2::jsonb,
        "updatedAt" = at AT TIME ZONE 'UTC', "updatedAtZ" = at FROM stamp WHERE id = $1"#;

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

async fn malformed_json_body(body: Body, headers: &HeaderMap) -> Option<Response> {
    let content_type = headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default();
    if !content_type.contains("application/json") {
        return None;
    }
    let bytes = to_bytes(body, BODY_LIMIT).await.ok()?;
    let text = String::from_utf8_lossy(&bytes);
    if text.trim().is_empty() {
        return None;
    }
    serde_json::from_slice::<Value>(&bytes).err().map(|error| {
        let message = json_parse_error(&text).unwrap_or_else(|| error.to_string());
        native_json(
            StatusCode::BAD_REQUEST,
            json!({
                "error": "Invalid request body",
                "issues": [{
                    "field": "body",
                    "message": message
                }]
            }),
            headers,
        )
    })
}

async fn resolve_resource(
    registry: &Registry,
    pool: &PgPool,
    session_id: &str,
) -> Result<String, sqlx::Error> {
    if let Some(resource) = registry.resource_for(session_id).await {
        return Ok(resource);
    }
    let bound = sqlx::query_scalar::<_, Option<String>>(THREAD_RESOURCE_SQL)
        .bind(session_id)
        .fetch_optional(pool)
        .await?;
    Ok(bound.flatten().unwrap_or_else(|| session_id.to_string()))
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
    let row = sqlx::query(THREAD_READ_SQL)
        .bind(thread_id)
        .fetch_optional(pool)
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
        return Ok(());
    }
    sqlx::query(OWNER_TRANSFER_SQL)
        .bind(thread_id)
        .bind(json!({"ownerId": "local"}))
        .execute(pool)
        .await
        .map_err(TransferError::Storage)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::{Method, Request};

    const PIN: &[u8] = include_bytes!("rust-controller-thread-owner-glm-original.json");

    fn rows() -> Vec<Value> {
        let pin: Value = serde_json::from_slice(PIN).expect("pin parses");
        pin["requests"].as_array().expect("requests").clone()
    }

    fn registry() -> Registry {
        let (_shutdown, receiver) = tokio::sync::watch::channel(false);
        Registry::new(receiver)
    }

    fn storage() -> ProjectReads {
        ProjectReads {
            pool: sqlx::PgPool::connect_lazy(
                "postgres://factory:factory@127.0.0.1:54339/scarlett_rust_parity",
            )
            .expect("lazy pool"),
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
                sqlx::PgPool::connect_lazy(
                    "postgres://factory:factory@127.0.0.1:54339/scarlett_rust_parity",
                )
                .expect("lazy pool"),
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
}
