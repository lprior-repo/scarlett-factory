//! Native health handler for the isolated Scarlett front door.

#![forbid(unsafe_code)]

use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};

const EXPOSED: HeaderValue =
    HeaderValue::from_static("Content-Length,X-Requested-With,WWW-Authenticate");

pub(crate) fn add_cors(request: &HeaderMap, response: &mut HeaderMap) {
    if let Some(origin) = joined_origin(request) {
        response.insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, origin);
    }
    response.insert(header::ACCESS_CONTROL_EXPOSE_HEADERS, EXPOSED);
    response.insert(header::VARY, HeaderValue::from_static("Origin"));
}

// Node's `Headers.get` comma-joins repeated Origin values and Hono's CORS echoes that string.
fn joined_origin(request: &HeaderMap) -> Option<HeaderValue> {
    let mut values = request.get_all(header::ORIGIN).iter();
    let first = values.next()?;
    let Some(second) = values.next() else {
        return (!first.is_empty()).then(|| first.clone());
    };
    let mut joined = first.as_bytes().to_vec();
    for value in std::iter::once(second).chain(values) {
        joined.extend_from_slice(b", ");
        joined.extend_from_slice(value.as_bytes());
    }
    HeaderValue::from_bytes(&joined).ok()
}

pub(super) fn get(request: &HeaderMap) -> Response {
    let mut response = (
        [(header::CONTENT_TYPE, "application/json")],
        r#"{"success":true}"#,
    )
        .into_response();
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
            "Content-Type,Authorization,A2A-Version,x-mastra-client-type,x-mastra-dev-playground,Mcp-Protocol-Version,Mcp-Method,Mcp-Name",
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
