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
pub(super) fn warmup() {
    slices::warmup();
}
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
    let Some(operation) = operations::Operation::find(request.method(), &routed) else {
        return Err(request);
    };
    let api = routed == "/api" || routed.starts_with("/api/");
    if !api && !super::factory_request_gate::local_request(&request) {
        return Ok(unauthorized(request.headers()));
    }
    let request = if !api {
        match tokio::time::timeout(std::time::Duration::from_secs(180), async {
            let (parts, body) = request.into_parts();
            let bytes =
                axum::body::to_bytes(body, super::factory_scarlett_api_gate::DEFAULT_BODY_LIMIT)
                    .await;
            match bytes {
                Ok(bytes) => Ok(axum::extract::Request::from_parts(
                    parts,
                    axum::body::Body::from(bytes),
                )),
                Err(_) => Err(parts),
            }
        })
        .await
        {
            Ok(Ok(request)) => request,
            Ok(Err(parts)) => {
                return Ok((
                    StatusCode::PAYLOAD_TOO_LARGE,
                    axum::Json(serde_json::json!({"error":"Request body too large"})),
                )
                    .into_response());
            }
            Err(_) => {
                return Ok((
                    StatusCode::GATEWAY_TIMEOUT,
                    axum::Json(serde_json::json!({"error":"Gateway Timeout"})),
                )
                    .into_response());
            }
        }
    } else {
        request
    };
    let Ok(future) = slices::dispatch(request) else {
        return Ok(internal_error());
    };
    match future.await {
        Ok(mut response) => {
            response.headers_mut().insert(
                axum::http::header::HeaderName::from_static(slices::SLICE_HEADER),
                axum::http::header::HeaderValue::from_static(operation.slice.id()),
            );
            Ok(response)
        }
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
