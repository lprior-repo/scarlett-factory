#![forbid(unsafe_code)]

use axum::http::{HeaderMap, header};
use axum::response::{IntoResponse, Response};

use super::add_cors;

pub(super) fn get(request: &HeaderMap, mcp_enabled: bool) -> Response {
    let mut response = (
        [(header::CONTENT_TYPE, "application/json")],
        if mcp_enabled {
            r#"{"knowledge":false,"mcp":true}"#
        } else {
            r#"{"knowledge":false,"mcp":false}"#
        },
    )
        .into_response();
    add_cors(request, response.headers_mut());
    response
}
