#![forbid(unsafe_code)]

use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};

const EXPOSED: HeaderValue =
    HeaderValue::from_static("Content-Length,X-Requested-With,WWW-Authenticate");

pub fn add_cors(origin: &HeaderMap, response: &mut HeaderMap) {
    if let Some(origin) = origin
        .get(header::ORIGIN)
        .filter(|origin| !origin.is_empty())
    {
        response.insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, origin.clone());
    }
    response.insert(header::ACCESS_CONTROL_EXPOSE_HEADERS, EXPOSED);
    response.insert(header::VARY, HeaderValue::from_static("Origin"));
}

pub fn get(request: &HeaderMap) -> Response {
    get_with_mode(request, "normal")
}

pub fn get_with_mode(request: &HeaderMap, mode: &str) -> Response {
    let body = serde_json::json!({"success":true,"status":"ok","mode":mode}).to_string();
    let mut response = (
        [(header::CONTENT_TYPE, "application/json")],
        body,
    )
        .into_response();
    add_cors(request, response.headers_mut());
    response
}

pub fn options(request: &HeaderMap) -> Response {
    let mut response = StatusCode::NO_CONTENT.into_response();
    let headers = response.headers_mut();
    add_cors(request, headers);
    headers.insert(
        header::VARY,
        HeaderValue::from_static("Origin, Access-Control-Request-Headers"),
    );
    headers.insert(header::ACCESS_CONTROL_ALLOW_HEADERS, HeaderValue::from_static(
        "Content-Type,Authorization,x-scarlett-client-type,x-scarlett-dev-playground,Mcp-Protocol-Version,Mcp-Method,Mcp-Name",
    ));
    headers.insert(
        header::ACCESS_CONTROL_ALLOW_METHODS,
        HeaderValue::from_static("GET,POST,PUT,PATCH,DELETE,OPTIONS"),
    );
    headers.insert(
        header::ACCESS_CONTROL_MAX_AGE,
        HeaderValue::from_static("3600"),
    );
    response
}

pub fn probe_router() -> axum::Router {
    probe_router_with_mode("normal")
}

pub fn install_probe_router() -> axum::Router {
    probe_router_with_mode("install")
}

fn probe_router_with_mode(mode: &'static str) -> axum::Router {
    axum::Router::new().route(
        "/health",
        axum::routing::get(move || async move { get_with_mode(&HeaderMap::new(), mode) }),
    )
}
