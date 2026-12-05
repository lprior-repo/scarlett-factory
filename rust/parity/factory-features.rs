//! Native `GET /web/config/features` handler for the isolated Scarlett lab.
//!
//! Scarlett does not configure knowledge. The caller resolves MCP availability
//! from the same process configuration as OAuth discovery.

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
