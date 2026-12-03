//! Native `GET /web/config/features` handler for the isolated Scarlett lab.
//!
//! Scarlett configures neither knowledge nor an MCP authorization server in
//! the default disposable lab. The router delegates other configurations.

#![forbid(unsafe_code)]

use axum::http::{HeaderMap, header};
use axum::response::{IntoResponse, Response};

use super::factory_health::add_cors;

pub(super) fn get(request: &HeaderMap) -> Response {
    let mut response = (
        [(header::CONTENT_TYPE, "application/json")],
        r#"{"knowledge":false,"mcp":false}"#,
    )
        .into_response();
    add_cors(request, response.headers_mut());
    response
}
