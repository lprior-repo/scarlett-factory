use std::{future::Future, pin::Pin};

use axum::{
    Json,
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde_json::{Value, json};

pub mod a2a;
pub mod channels;
pub mod scope;

pub type BoxFuture<T> = Pin<Box<dyn Future<Output = T> + Send + 'static>>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RouteMeta {
    pub operation: &'static str,
    pub method: &'static str,
    pub path: &'static str,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PortError {
    pub status: StatusCode,
    pub message: String,
    pub retryable: bool,
}

impl PortError {
    pub fn new(status: StatusCode, message: impl Into<String>) -> Self {
        Self {
            status,
            message: message.into(),
            retryable: status.is_server_error(),
        }
    }

    pub fn not_found(message: impl Into<String>) -> Self {
        Self::new(StatusCode::NOT_FOUND, message)
    }

    pub fn bad_request(message: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, message)
    }

    pub fn store(error: impl std::fmt::Display) -> Self {
        Self::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("Storage unavailable: {error}. Retry the request."),
        )
    }
}

impl IntoResponse for PortError {
    fn into_response(self) -> Response {
        let mut body = json!({"error": self.message});
        if self.retryable {
            body["retry"] = Value::Bool(true);
        }
        (self.status, Json(body)).into_response()
    }
}

pub const ROUTES: &[RouteMeta] = &[
    RouteMeta {
        operation: "GET_AGENT_CARD_ROUTE",
        method: "GET",
        path: "/api/.well-known/:agentId/agent-card.json",
    },
    RouteMeta {
        operation: "AGENT_EXECUTION_ROUTE",
        method: "POST",
        path: "/api/a2a/:agentId",
    },
    RouteMeta {
        operation: "LIST_CHANNEL_PLATFORMS_ROUTE",
        method: "GET",
        path: "/api/channels/platforms",
    },
    RouteMeta {
        operation: "LIST_CHANNEL_INSTALLATIONS_ROUTE",
        method: "GET",
        path: "/api/channels/:platform/installations",
    },
    RouteMeta {
        operation: "CONNECT_CHANNEL_ROUTE",
        method: "POST",
        path: "/api/channels/:platform/connect",
    },
    RouteMeta {
        operation: "RECONCILE_CHANNEL_ROUTE",
        method: "POST",
        path: "/api/channels/:platform/:agentId/reconcile",
    },
    RouteMeta {
        operation: "DISCONNECT_CHANNEL_ROUTE",
        method: "POST",
        path: "/api/channels/:platform/:agentId/disconnect",
    },
];

pub fn router(channel_service: channels::Service, a2a_service: a2a::Service) -> axum::Router {
    axum::Router::new()
        .merge(channels::router(channel_service))
        .merge(a2a::router(a2a_service))
}
