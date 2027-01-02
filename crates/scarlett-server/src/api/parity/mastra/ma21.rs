use axum::{
    Json, Router,
    extract::Path,
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::{get, post},
};
use serde_json::{Value, json};

use crate::units::parity::{Operation, State};

#[path = "agent_card.rs"]
mod agent_card;

pub(crate) use agent_card::routes;

pub(crate) fn channel_routes() -> Router {
    Router::new()
        .route("/api/channels/platforms", get(platforms))
        .route("/api/channels/{platform}/installations", get(unregistered))
        .route("/api/channels/{platform}/connect", post(connect))
        .route(
            "/api/channels/{platform}/{agent_id}/reconcile",
            post(unregistered_with_agent),
        )
        .route(
            "/api/channels/{platform}/{agent_id}/disconnect",
            post(unregistered_with_agent),
        )
}

async fn platforms() -> Json<serde_json::Value> {
    Json(json!([]))
}

async fn unregistered(Path(platform): Path<String>) -> Response {
    unregistered_response(&platform)
}

async fn unregistered_with_agent(Path((platform, _agent_id)): Path<(String, String)>) -> Response {
    unregistered_response(&platform)
}

fn unregistered_response(platform: &str) -> Response {
    (
        StatusCode::NOT_FOUND,
        Json(json!({
            "error": format!("Channel {platform:?} is not registered. Available: none")
        })),
    )
        .into_response()
}

async fn connect(
    Path(platform): Path<String>,
    body: Result<Json<Value>, axum::extract::rejection::JsonRejection>,
) -> Response {
    match body {
        Ok(Json(body)) if body.get("agentId").is_some_and(Value::is_string) => {
            unregistered_response(&platform)
        }
        Ok(Json(body)) => invalid_connect(body.get("agentId"), "agentId"),
        Err(_) => invalid_connect(None, "agentId"),
    }
}

fn invalid_connect(value: Option<&Value>, field: &str) -> Response {
    let received = match value {
        None => "undefined",
        Some(Value::Null) => "null",
        Some(Value::Bool(_)) => "boolean",
        Some(Value::Number(_)) => "number",
        Some(Value::String(_)) => "string",
        Some(Value::Array(_)) => "array",
        Some(Value::Object(_)) => "object",
    };
    (
        StatusCode::BAD_REQUEST,
        Json(json!({
            "error": "Invalid request body",
            "issues": [{
                "field": field,
                "message": format!("Invalid input: expected string, received {received}")
            }]
        })),
    )
        .into_response()
}

pub(crate) const OPERATIONS: &[Operation] = &[
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "AGENT_EXECUTION_ROUTE",
        method: "POST",
        path: "/api/a2a/:agentId",
        slice: "MA21",
        state: crate::units::parity::State::Typed501,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "LIST_CHANNEL_PLATFORMS_ROUTE",
        method: "GET",
        path: "/api/channels/platforms",
        slice: "MA21",
        state: State::ExistingSurface,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "LIST_CHANNEL_INSTALLATIONS_ROUTE",
        method: "GET",
        path: "/api/channels/:platform/installations",
        slice: "MA21",
        state: State::ExistingSurface,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "CONNECT_CHANNEL_ROUTE",
        method: "POST",
        path: "/api/channels/:platform/connect",
        slice: "MA21",
        state: State::ExistingSurface,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "RECONCILE_CHANNEL_ROUTE",
        method: "POST",
        path: "/api/channels/:platform/:agentId/reconcile",
        slice: "MA21",
        state: State::ExistingSurface,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "DISCONNECT_CHANNEL_ROUTE",
        method: "POST",
        path: "/api/channels/:platform/:agentId/disconnect",
        slice: "MA21",
        state: State::ExistingSurface,
        public: false,
        body_limit: 4718592,
    },
];

#[cfg(test)]
pub(crate) fn router() -> Router {
    crate::units::parity::typed501_router_for(OPERATIONS)
        .merge(agent_card::routes())
        .merge(channel_routes())
}

#[cfg(test)]
mod tests {
    use axum::{
        body::Body,
        http::{Request, StatusCode},
    };
    use tower::ServiceExt;

    use super::{OPERATIONS, router};
    use crate::units::parity::sample_path;

    #[tokio::test]
    async fn deferred_ma21_operations_name_their_dependencies()
    -> Result<(), Box<dyn std::error::Error>> {
        assert_eq!(OPERATIONS.len(), 6);
        let app = router();
        for operation in OPERATIONS
            .iter()
            .filter(|operation| operation.state == crate::units::parity::State::Typed501)
        {
            let request = Request::builder()
                .method(operation.method)
                .uri(sample_path(operation.path))
                .body(Body::empty())?;
            let response = app.clone().oneshot(request).await?;
            assert_eq!(response.status(), StatusCode::NOT_IMPLEMENTED);
            let body = axum::body::to_bytes(response.into_body(), 4096).await?;
            let body: serde_json::Value = serde_json::from_slice(&body)?;
            assert_eq!(
                body["dependency"],
                "scarlett_runtime::api_runs::{PgEventSource, follow}"
            );
            assert_eq!(body["slice"], "MA21");
        }
        Ok(())
    }

    #[tokio::test]
    async fn empty_channel_registry_matches_the_no_adapter_contract()
    -> Result<(), Box<dyn std::error::Error>> {
        let app = router();
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("GET")
                    .uri("/api/channels/platforms")
                    .body(Body::empty())?,
            )
            .await?;
        assert_eq!(response.status(), StatusCode::OK);
        let body = axum::body::to_bytes(response.into_body(), 4096).await?;
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&body)?,
            serde_json::json!([])
        );

        for (method, uri) in [
            ("GET", "/api/channels/slack/installations"),
            ("POST", "/api/channels/slack/connect"),
            ("POST", "/api/channels/slack/agent-1/reconcile"),
            ("POST", "/api/channels/slack/agent-1/disconnect"),
        ] {
            let response = app
                .clone()
                .oneshot(
                    Request::builder()
                        .method(method)
                        .uri(uri)
                        .header("content-type", "application/json")
                        .body(Body::from("{\"agentId\":\"agent-1\"}"))?,
                )
                .await?;
            assert_eq!(response.status(), StatusCode::NOT_FOUND, "{uri}");
            let body = axum::body::to_bytes(response.into_body(), 4096).await?;
            let body: serde_json::Value = serde_json::from_slice(&body)?;
            assert_eq!(
                body["error"],
                "Channel \"slack\" is not registered. Available: none"
            );
        }

        let response = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/channels/slack/connect")
                    .header("content-type", "application/json")
                    .body(Body::from("{\"agentId\":7}"))?,
            )
            .await?;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let body = axum::body::to_bytes(response.into_body(), 4096).await?;
        let body: serde_json::Value = serde_json::from_slice(&body)?;
        assert_eq!(
            body,
            serde_json::json!({
                "error": "Invalid request body",
                "issues": [{
                    "field": "agentId",
                    "message": "Invalid input: expected string, received number"
                }]
            })
        );
        Ok(())
    }
}
