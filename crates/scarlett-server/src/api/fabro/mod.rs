#![forbid(unsafe_code)]

use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::http::{HeaderValue, Request};
use axum::middleware::Next;
use axum::response::Response;
use uuid::Uuid;

pub mod model;
pub mod pair;
pub mod sessions;

#[cfg(test)]
mod tests;

pub use sessions::{AccessControl, AccessKind, ApiError, Scope, SessionService};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RouteMethod {
    Get,
    Post,
    Delete,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Operation {
    pub method: RouteMethod,
    pub path: &'static str,
    pub name: &'static str,
}

pub const OPERATIONS: [Operation; 13] = [
    Operation {
        method: RouteMethod::Get,
        path: "/api/v1/runs/{id}/sessions",
        name: "listRunSessions",
    },
    Operation {
        method: RouteMethod::Post,
        path: "/api/v1/runs/{id}/sessions",
        name: "createRunSession",
    },
    Operation {
        method: RouteMethod::Get,
        path: "/api/v1/sessions/{id}",
        name: "getSession",
    },
    Operation {
        method: RouteMethod::Get,
        path: "/api/v1/sessions/{id}/events",
        name: "listSessionEvents",
    },
    Operation {
        method: RouteMethod::Get,
        path: "/api/v1/sessions/{id}/attach",
        name: "attachSessionEvents",
    },
    Operation {
        method: RouteMethod::Post,
        path: "/api/v1/sessions/{id}/turns",
        name: "submitSessionTurn",
    },
    Operation {
        method: RouteMethod::Post,
        path: "/api/v1/sessions/{id}/turns/{turnId}/interrupt",
        name: "interruptSessionTurn",
    },
    Operation {
        method: RouteMethod::Get,
        path: "/api/v1/runs/{id}/pair",
        name: "getRunPairStatus",
    },
    Operation {
        method: RouteMethod::Post,
        path: "/api/v1/runs/{id}/pair",
        name: "startRunPair",
    },
    Operation {
        method: RouteMethod::Get,
        path: "/api/v1/runs/{id}/pair/{pair_id}",
        name: "getRunPair",
    },
    Operation {
        method: RouteMethod::Delete,
        path: "/api/v1/runs/{id}/pair/{pair_id}",
        name: "endRunPair",
    },
    Operation {
        method: RouteMethod::Post,
        path: "/api/v1/runs/{id}/pair/{pair_id}/messages",
        name: "sendRunPairMessage",
    },
    Operation {
        method: RouteMethod::Get,
        path: "/api/v1/runs/{id}/pair/{pair_id}/transcript",
        name: "getRunPairTranscript",
    },
];

#[derive(Clone)]
pub struct AppState {
    pub service: SessionService,
    pub access: Arc<dyn AccessControl>,
}

pub fn router(service: SessionService, access: Arc<dyn AccessControl>) -> Router {
    Router::new()
        .merge(sessions::routes())
        .merge(pair::routes())
        .with_state(AppState { service, access })
        .layer(axum::middleware::from_fn(request_id_layer))
}

pub const REQUEST_ID_HEADER: &str = "x-request-id";

async fn request_id_layer(mut request: Request<Body>, next: Next) -> Response {
    let id = Uuid::new_v4().to_string();
    request.extensions_mut().insert(id.clone());
    let mut response = next.run(request).await;
    if let Ok(value) = HeaderValue::from_str(&id) {
        response.headers_mut().insert(REQUEST_ID_HEADER, value);
    }
    response
}

pub(crate) mod artifacts;
pub(crate) mod production;
pub(crate) mod fb01;
pub(crate) mod fb02;
pub(crate) mod fb03;
pub(crate) mod fb04;
pub(crate) mod fb05;
pub(crate) mod fb06;
pub(crate) mod fb07;
pub(crate) mod fb08;
pub(crate) mod fb09;
pub(crate) mod fb10;
pub(crate) mod fb11;
pub(crate) mod fb12;
pub(crate) mod fb13;
pub(crate) mod fb14;
pub(crate) mod fb15;
pub(crate) mod fb16;
pub(crate) mod fb17;
pub(crate) mod terminal;
