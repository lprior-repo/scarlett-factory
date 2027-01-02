use axum::{
    Json, Router,
    extract::Path,
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::{get, post},
};
use serde_json::{Value, json};

use crate::units::contract::{Operation, State};
use axum::extract::State as Adapter;

#[path = "channel_installations.rs"]
mod installations;
use installations::{Channel, Registry};

#[cfg(test)]
#[path = "channel_tests.rs"]
mod channel_tests;

#[path = "agent_card.rs"]
mod agent_card;

pub(crate) use agent_card::routes;

pub(crate) fn channel_routes() -> Router {
    configured_routes(Registry::configured())
}

fn configured_routes(registry: Registry) -> Router {
    Router::new()
        .route("/api/channels/platforms", get(platforms))
        .route("/api/channels/{platform}/installations", get(installations::list))
        .route("/api/channels/{platform}/connect", post(connect))
        .route("/api/channels/{platform}/{agent_id}/messages", post(send_message))
        .route(
            "/api/channels/{platform}/{agent_id}/reconcile",
            post(installations::reconcile),
        )
        .route(
            "/api/channels/{platform}/{agent_id}/disconnect",
            post(installations::disconnect),
        )
        .with_state(registry)
}

async fn platforms(Adapter(registry): Adapter<Registry>) -> Json<Value> {
    Json(registry.platforms())
}

async fn connect(
    Path(platform): Path<String>,
    Adapter(registry): Adapter<Registry>,
    request: axum::extract::Request,
) -> Result<Json<Value>, Response> {
    use axum::extract::FromRequest;
    let channel = Channel::resolve(&registry, &platform, request.extensions());
    let Json(body) = Json::<Value>::from_request(request, &()).await
        .map_err(|_| invalid_connect(None, "agentId"))?;
    let agent = body.get("agentId").and_then(Value::as_str)
        .ok_or_else(|| invalid_connect(body.get("agentId"), "agentId"))?;
    channel?.connect(agent, &body["options"]).await
}

async fn send_message(
    Path((platform, agent)): Path<(String, String)>,
    Adapter(registry): Adapter<Registry>,
    request: axum::extract::Request,
) -> Result<Json<Value>, Response> {
    use axum::extract::FromRequest;
    let channel = Channel::resolve(&registry, &platform, request.extensions())?;
    let Json(body) = Json::<Value>::from_request(request, &()).await
        .map_err(|_| invalid_connect(None, "body"))?;
    channel.send(&agent, &body).await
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
        family: crate::units::contract::Family::AgentApi,
        operation: "AGENT_EXECUTION_ROUTE",
        method: "POST",
        path: "/api/a2a/:agentId",
        slice: "MA21",
        state: State::ExistingSurface,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "LIST_CHANNEL_PLATFORMS_ROUTE",
        method: "GET",
        path: "/api/channels/platforms",
        slice: "MA21",
        state: State::ExistingSurface,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "LIST_CHANNEL_INSTALLATIONS_ROUTE",
        method: "GET",
        path: "/api/channels/:platform/installations",
        slice: "MA21",
        state: State::ExistingSurface,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "CONNECT_CHANNEL_ROUTE",
        method: "POST",
        path: "/api/channels/:platform/connect",
        slice: "MA21",
        state: State::ExistingSurface,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "RECONCILE_CHANNEL_ROUTE",
        method: "POST",
        path: "/api/channels/:platform/:agentId/reconcile",
        slice: "MA21",
        state: State::ExistingSurface,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "SEND_CHANNEL_MESSAGE_ROUTE",
        method: "POST",
        path: "/api/channels/:platform/:agentId/messages",
        slice: "CHANNEL",
        state: State::ExistingSurface,
        public: false,
        body_limit: 65536,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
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
    crate::units::contract::typed501_router_for(OPERATIONS)
        .merge(agent_card::routes())
        .merge(super::a2a::routes())
        .merge(configured_routes(Registry::default()))
}

#[cfg(test)]
mod tests {
    use axum::{
        body::Body,
        http::{Request, StatusCode},
    };
    use tower::ServiceExt;

    use super::router;

    #[tokio::test]
    async fn empty_channel_registry_matches_the_no_adapter_contract()
    -> Result<(), Box<dyn std::error::Error>> {
        let app = router();
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .extension(crate::connection_metadata::loopback())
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
                        .extension(crate::connection_metadata::loopback())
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
                    .extension(crate::connection_metadata::loopback())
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
