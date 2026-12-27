use axum::{
    extract::Request,
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
};

use crate::units::add_cors;

pub(super) async fn handle(request: Request) -> Response {
    route_not_found(request.headers())
}

pub(super) async fn handle_write(headers: &HeaderMap) -> Response {
    route_not_found(headers)
}

fn route_not_found(headers: &HeaderMap) -> Response {
    let mut response = (
        StatusCode::NOT_FOUND,
        [(header::CONTENT_TYPE, "text/plain; charset=UTF-8")],
        "404 Not Found",
    )
        .into_response();
    add_cors(headers, response.headers_mut());
    response
}

#[cfg(test)]
mod tests {
    use super::super::test_support::{registry, storage};
    use super::super::{BODY_LIMIT, Original};
    use axum::{
        Extension,
        body::{Body, to_bytes},
        extract::State,
        http::{Method, Request, header},
    };
    use scarlett_runtime::live_sessions::live_runs::LiveRunRegistry;
    use serde_json::Value;
    use std::sync::Arc;
}
