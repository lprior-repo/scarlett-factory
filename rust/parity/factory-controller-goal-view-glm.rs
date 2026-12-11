use axum::{
    extract::{Request, State},
    http::{HeaderMap, StatusCode},
    response::Response,
};
use serde_json::{Value, json};
use sqlx::PgPool;

use super::{
    Original, ProjectReads, Registry, controller_not_found, native_json, original,
    plain_loopback_request, session_not_started,
};
use crate::units::{hono_decode_component, hono_query_pairs};

const REMOVED_SCOPE: &str = "sessionScope was removed; address the session by sessionId";
const GOAL_STATE_TYPE: &str = "goal";

const OWN_THREAD_SQL: &str = "SELECT id FROM mastra_threads WHERE id = $1";
const GOAL_SQL: &str =
    "SELECT value FROM mastra_thread_state WHERE \"threadId\" = $1 AND \"type\" = $2";

pub(super) async fn handle(
    original_state: Original,
    storage: ProjectReads,
    registry: &Registry,
    controller_id: &str,
    session_id: &str,
    request: Request,
) -> Response {
    if !matches!(original_state, Original::Disabled) {
        return original::proxy(State(original_state), request).await;
    }
    let headers = request.headers();
    if !plain_loopback_request(&request) {
        return native_json(
            StatusCode::UNAUTHORIZED,
            json!({"error":"unauthorized"}),
            headers,
        );
    }
    let controller_id = hono_decode_component(controller_id);
    let session_id = hono_decode_component(session_id);
    if removed_scope(&request) {
        return removed_scope_response(headers);
    }
    if controller_id != "code" {
        return native_json(
            StatusCode::NOT_FOUND,
            controller_not_found(&controller_id),
            headers,
        );
    }
    let live_thread = registry.thread_for(&session_id).await;
    let thread = match resolve_thread(&storage.pool, &session_id, live_thread.as_deref()).await {
        Ok(Some(thread)) => thread,
        Ok(None) => {
            return native_json(
                StatusCode::NOT_FOUND,
                session_not_started(&session_id),
                headers,
            );
        }
        Err(error) => return storage_error(error, headers),
    };
    match read_goal(&storage.pool, &thread).await {
        Ok(body) => native_json(StatusCode::OK, body, headers),
        Err(error) => storage_error(error, headers),
    }
}

async fn resolve_thread(
    pool: &PgPool,
    session_id: &str,
    live_thread: Option<&str>,
) -> Result<Option<String>, sqlx::Error> {
    if let Some(thread) = live_thread {
        return Ok(Some(thread.to_owned()));
    }
    let own = sqlx::query_scalar::<_, String>(OWN_THREAD_SQL)
        .bind(session_id)
        .fetch_optional(pool)
        .await?;
    Ok(own)
}

async fn read_goal(pool: &PgPool, thread: &str) -> Result<Value, sqlx::Error> {
    let value: Option<Value> = sqlx::query_scalar(GOAL_SQL)
        .bind(thread)
        .bind(GOAL_STATE_TYPE)
        .fetch_optional(pool)
        .await?
        .flatten();
    Ok(match value {
        Some(value) => json!({"goal": value}),
        None => json!({}),
    })
}

fn removed_scope(request: &Request) -> bool {
    hono_query_pairs(request)
        .iter()
        .any(|(key, _)| key == "sessionScope")
}

fn removed_scope_response(headers: &HeaderMap) -> Response {
    native_json(
        StatusCode::BAD_REQUEST,
        json!({
            "error":"Invalid query parameters",
            "issues":[{"field":"sessionScope","message":REMOVED_SCOPE}]
        }),
        headers,
    )
}

fn storage_error(error: impl std::fmt::Display, headers: &HeaderMap) -> Response {
    tracing::error!(%error, "controller goal read failed");
    native_json(
        StatusCode::INTERNAL_SERVER_ERROR,
        json!({"error":"error reading controller goal"}),
        headers,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::{Body, to_bytes};
    use axum::http::Method;

    const PIN: &[u8] = include_bytes!("rust-controller-goal-view-glm-original.json");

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
        query: &str,
        origin: Option<&str>,
    ) -> (u64, Value) {
        let uri = format!(
            "http://localhost/api/agent-controller/{controller_id}/sessions/{session_id}/goal{query}"
        );
        let mut builder = Request::builder().method(Method::GET).uri(&uri);
        if let Some(origin) = origin {
            builder = builder.header("origin", origin);
        }
        let request = builder.body(Body::empty()).expect("request builds");
        let response = handle(
            Original::Disabled,
            storage(),
            &registry(),
            controller_id,
            session_id,
            request,
        )
        .await;
        let status = u64::from(response.status().as_u16());
        let bytes = to_bytes(response.into_body(), 1_048_576)
            .await
            .expect("body reads");
        let value = serde_json::from_slice(&bytes).expect("json body");
        (status, value)
    }

    #[tokio::test]
    async fn db_free_failures_match_the_pinned_goal() {
        let rows = rows();
        let cases = [
            (
                "goal_unknown_controller",
                "unknown",
                "goal-glm-live",
                "",
                None,
            ),
            (
                "goal_removed_scope",
                "code",
                "goal-glm-live",
                "?sessionScope=retired",
                None,
            ),
            (
                "goal_remote_origin",
                "code",
                "goal-glm-live",
                "",
                Some("http://evil.example"),
            ),
        ];
        for (name, controller_id, session_id, query, origin) in cases {
            let row = rows
                .iter()
                .find(|row| row["name"] == name)
                .expect("pinned case");
            let (status, value) = replay(controller_id, session_id, query, origin).await;
            assert_eq!(status, row["status"].as_u64().expect("status"), "{name}");
            assert_eq!(value, row["body"], "{name}");
        }
    }
}
