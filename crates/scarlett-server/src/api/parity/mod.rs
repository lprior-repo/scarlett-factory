use axum::extract::Request;
use axum::http::{HeaderMap, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use serde_json::json;

#[path = "credentials.rs"]
pub(crate) mod credentials;
#[path = "error.rs"]
pub(crate) mod error;
#[cfg(test)]
#[path = "mounted_tests.rs"]
mod mounted_tests;
#[path = "operations.rs"]
pub(crate) mod operations;
#[path = "page.rs"]
pub(crate) mod page;
#[path = "principal.rs"]
pub(crate) mod principal;
#[path = "project.rs"]
pub(crate) mod project;
#[path = "request_id.rs"]
pub(crate) mod request_id;
#[path = "slices/mod.rs"]
mod slices;
#[cfg(test)]
#[path = "table_tests.rs"]
mod table_tests;

pub(super) fn mounted(method: &Method, path: &str) -> bool {
    operations::Operation::find(method, path).is_some()
}

pub(super) async fn serve(request: Request) -> Result<Response, Request> {
    if request.method() == Method::OPTIONS {
        return Err(request);
    }
    let routed = super::factory_scarlett_api_stored_agents::hono_routed_path(request.uri().path());
    if operations::Operation::find(request.method(), &routed).is_none() {
        return Err(request);
    }
    let api = routed == "/api" || routed.starts_with("/api/");
    if !api && !super::factory_request_gate::local_request(&request) {
        return Ok(unauthorized(request.headers()));
    }
    let Ok(future) = slices::dispatch(request) else {
        return Ok(internal_error());
    };
    match future.await {
        Ok(response) => Ok(response),
        Err(never) => match never {},
    }
}

fn unauthorized(headers: &HeaderMap) -> Response {
    crate::units::native_json(
        StatusCode::UNAUTHORIZED,
        json!({"error": "unauthorized"}),
        headers,
    )
}

fn internal_error() -> Response {
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        axum::Json(json!({"error": "Internal Server Error"})),
    )
        .into_response()
}
