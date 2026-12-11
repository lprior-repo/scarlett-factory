use axum::{
    body::{Body, to_bytes},
    http::{HeaderMap, StatusCode, header},
    response::Response,
};
use serde_json::{Value, json};
use sqlx::PgPool;

use super::{
    BODY_LIMIT, ProjectReads, Registry, controller_not_found, native_json, session_not_started,
};
use crate::units::hono_decode_component;
use mastra_contracts::v8_json_diagnostic::json_parse_error;

const THREAD_RESOURCE_SQL: &str = r#"SELECT "resourceId" FROM mastra_threads WHERE id = $1"#;

const SCOPED_THREAD_SQL: &str = r#"SELECT 1 FROM mastra_threads WHERE "resourceId" = $1
    AND NOT COALESCE(metadata @> '{"forkedSubagent":true}'::jsonb, false)
    LIMIT 1"#;

pub(super) async fn handle(
    registry: &Registry,
    storage: &ProjectReads,
    controller_id: &str,
    session_id: &str,
    body: Body,
    headers: &HeaderMap,
) -> Response {
    let controller_id = hono_decode_component(controller_id);
    let session_id = hono_decode_component(session_id);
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
    match resumable(registry, &storage.pool, &session_id).await {
        Ok(true) => native_json(StatusCode::OK, json!({"ok": true}), headers),
        Ok(false) => native_json(
            StatusCode::NOT_FOUND,
            session_not_started(&session_id),
            headers,
        ),
        Err(error) => {
            tracing::error!(%error, "controller abort storage failed");
            native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error": "error aborting controller session"}),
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

async fn resumable(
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

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::{Method, Request};

    const PIN: &[u8] = include_bytes!("rust-controller-abort-glm-original.json");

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

    async fn replay(controller_id: &str, session_id: &str, body: &'static str) -> (u64, Value) {
        let request = Request::builder()
            .method(Method::POST)
            .uri("/api/agent-controller/x/sessions/y/abort")
            .header("content-type", "application/json")
            .body(Body::from(body))
            .expect("request builds");
        let (parts, body) = request.into_parts();
        let response = handle(
            &registry(),
            &storage(),
            controller_id,
            session_id,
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
    async fn failures_match_the_pinned_abort() {
        let rows = rows();
        let cases = [
            (
                "abort_unknown_controller",
                "unknown",
                "abort-glm-never",
                "{}",
            ),
            ("abort_malformed_body", "code", "abort-glm-live", "{"),
            (
                "abort_malformed_unknown_controller",
                "unknown",
                "abort-glm-never",
                "{",
            ),
        ];
        for (name, controller_id, session_id, body) in cases {
            let row = rows
                .iter()
                .find(|row| row["name"] == name)
                .expect("pinned case");
            let (status, value) = replay(controller_id, session_id, body).await;
            assert_eq!(status, row["status"].as_u64().expect("status"), "{name}");
            assert_eq!(value, row["body"], "{name}");
        }
    }
}
