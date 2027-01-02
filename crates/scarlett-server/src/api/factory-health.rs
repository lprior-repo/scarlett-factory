#![forbid(unsafe_code)]

use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};

const EXPOSED: HeaderValue =
    HeaderValue::from_static("Content-Length,X-Requested-With,WWW-Authenticate");

pub(crate) fn add_cors(origin: &HeaderMap, response: &mut HeaderMap) {
    if let Some(origin) = origin
        .get(header::ORIGIN)
        .filter(|origin| !origin.is_empty())
    {
        response.insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, origin.clone());
    }
    response.insert(header::ACCESS_CONTROL_EXPOSE_HEADERS, EXPOSED);
    response.insert(header::VARY, HeaderValue::from_static("Origin"));
}

pub(super) fn get(request: &HeaderMap) -> Response {
    let body = serde_json::json!({
        "success": true,
        "status": "ok",
        "mode": crate::install_runtime::mode(),
        "run_engine": {
            "status": crate::run_engine::status().as_str(),
            "error": crate::run_engine::failure(),
        },
    })
    .to_string();
    let mut response = ([(header::CONTENT_TYPE, "application/json")], body).into_response();
    add_cors(request, response.headers_mut());
    response
}

pub(super) fn options(request: &HeaderMap) -> Response {
    let mut response = StatusCode::NO_CONTENT.into_response();
    let headers = response.headers_mut();
    add_cors(request, headers);
    headers.insert(
        header::VARY,
        HeaderValue::from_static("Origin, Access-Control-Request-Headers"),
    );
    headers.insert(
        header::ACCESS_CONTROL_ALLOW_HEADERS,
        HeaderValue::from_static(
            "Content-Type,Authorization,x-scarlett-client-type,x-scarlett-dev-playground,x-scarlett-project,Mcp-Protocol-Version,Mcp-Method,Mcp-Name",
        ),
    );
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
