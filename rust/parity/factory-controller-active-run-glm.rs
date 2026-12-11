use axum::{
    extract::{Request, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
};

use super::{Original, original};
use crate::units::add_cors;

pub(super) async fn handle(original_state: Original, request: Request) -> Response {
    if !matches!(original_state, Original::Disabled) {
        return original::proxy(State(original_state), request).await;
    }
    route_not_found(request.headers())
}

pub(super) async fn handle_write(headers: &HeaderMap) -> Response {
    route_not_found(headers)
}

fn route_not_found(headers: &HeaderMap) -> Response {
    let mut response = (
        StatusCode::NOT_FOUND,
        [(header::CONTENT_TYPE, "text/plain; charset=UTF-8")],
        "404 Not Found",
    )
        .into_response();
    add_cors(headers, response.headers_mut());
    response
}

#[cfg(test)]
mod tests {
    use super::super::{BODY_LIMIT, Original, ProjectReads, Registry};
    use axum::{
        Extension,
        body::{Body, to_bytes},
        extract::State,
        http::{Method, Request, header},
    };
    use serde_json::Value;
    use std::sync::Arc;

    const PIN: &[u8] = include_bytes!("rust-controller-active-run-glm-original.json");
    const LIVE_ACTIVE: &str = "/api/agent-controller/code/sessions/active-run-glm-live/active";
    const LIVE_ACTIVE_SCOPE: &str =
        "/api/agent-controller/code/sessions/active-run-glm-live/active?sessionScope=retired";
    const COLD_ACTIVE: &str = "/api/agent-controller/code/sessions/active-run-glm-cold/active";
    const NEVER_ACTIVE: &str = "/api/agent-controller/code/sessions/active-run-glm-never/active";
    const UNKNOWN_ACTIVE: &str =
        "/api/agent-controller/unknown/sessions/active-run-glm-never/active";

    fn rows() -> Vec<Value> {
        let pin: Value = serde_json::from_slice(PIN).expect("pin parses");
        pin["requests"].as_array().expect("requests array").clone()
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
        method: Method,
        uri: &str,
        origin: Option<&str>,
        body: &'static str,
    ) -> (u64, Option<String>, Value) {
        let mut builder = Request::builder()
            .method(method)
            .uri(uri)
            .header(header::HOST, "127.0.0.1");
        if let Some(origin) = origin {
            builder = builder.header(header::ORIGIN, origin);
        }
        let request = builder.body(Body::from(body)).expect("request builds");
        let response = super::super::handle(
            State(Original::Disabled),
            Extension(storage()),
            Extension(Arc::new(registry())),
            request,
        )
        .await;
        let status = u64::from(response.status().as_u16());
        let content_type = response
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned);
        let bytes = to_bytes(response.into_body(), BODY_LIMIT)
            .await
            .expect("body reads");
        let value = serde_json::from_slice::<Value>(&bytes)
            .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into_owned()));
        (status, content_type, value)
    }

    #[tokio::test]
    async fn active_run_cases_match_the_pinned_original() {
        let rows = rows();
        let cases: [(&str, Method, &str, Option<&str>, &'static str); 17] = [
            ("active_live", Method::GET, LIVE_ACTIVE, None, ""),
            ("active_recorded_run", Method::GET, LIVE_ACTIVE, None, ""),
            ("active_cold", Method::GET, COLD_ACTIVE, None, ""),
            ("active_never", Method::GET, NEVER_ACTIVE, None, ""),
            (
                "active_unknown_controller",
                Method::GET,
                UNKNOWN_ACTIVE,
                None,
                "",
            ),
            (
                "active_empty_session",
                Method::GET,
                "/api/agent-controller/code/sessions//active",
                None,
                "",
            ),
            (
                "active_removed_scope",
                Method::GET,
                LIVE_ACTIVE_SCOPE,
                None,
                "",
            ),
            (
                "active_removed_scope_write",
                Method::POST,
                LIVE_ACTIVE_SCOPE,
                None,
                "{}",
            ),
            (
                "active_remote_origin",
                Method::GET,
                LIVE_ACTIVE,
                Some("http://evil.example"),
                "",
            ),
            (
                "active_remote_origin_write",
                Method::POST,
                LIVE_ACTIVE,
                Some("http://evil.example"),
                "{}",
            ),
            (
                "active_write_invalid_body_post",
                Method::POST,
                LIVE_ACTIVE,
                None,
                "{",
            ),
            (
                "active_write_invalid_body_put",
                Method::PUT,
                LIVE_ACTIVE,
                None,
                "{",
            ),
            (
                "active_write_invalid_body_delete",
                Method::DELETE,
                LIVE_ACTIVE,
                None,
                "{",
            ),
            (
                "active_write_invalid_body_patch",
                Method::PATCH,
                LIVE_ACTIVE,
                None,
                "{",
            ),
            (
                "active_write_valid_body",
                Method::POST,
                LIVE_ACTIVE,
                None,
                "{\"note\":\"ignored\"}",
            ),
            (
                "active_write_empty_body",
                Method::POST,
                LIVE_ACTIVE,
                None,
                "",
            ),
            (
                "active_write_unknown_controller",
                Method::POST,
                UNKNOWN_ACTIVE,
                None,
                "{}",
            ),
        ];
        for (name, method, uri, origin, body) in cases {
            let row = rows
                .iter()
                .find(|row| row["name"] == name)
                .expect("pinned case");
            let (status, content_type, value) = replay(method, uri, origin, body).await;
            assert_eq!(status, row["status"].as_u64().expect("status"), "{name}");
            assert_eq!(
                content_type.as_deref(),
                row["contentType"].as_str(),
                "{name}"
            );
            assert_eq!(value, row["body"], "{name}");
        }
    }
}
