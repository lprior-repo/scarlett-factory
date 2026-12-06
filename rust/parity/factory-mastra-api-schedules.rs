//! Native Mastra system-information endpoints, backed by generated build snapshots.

#![forbid(unsafe_code)]

use axum::extract::State;
use axum::http::Method;
use axum::response::Response;

use super::{Original, local_mutation_request, native_raw_json};

const API_SCHEMA: &str = include_str!("factory-mastra-api-schema.json");
const PACKAGES: &str = include_str!("factory-mastra-packages-response.json");

pub(super) async fn handle(
    State(original): State<Original>,
    request: axum::extract::Request,
) -> Response {
    if !local_mutation_request(&request) || request.method() != Method::GET {
        return super::original::proxy(State(original), request).await;
    }
    let body = match request.uri().path() {
        "/api/system/api-schema" => API_SCHEMA,
        "/api/system/packages" => PACKAGES,
        _ => return super::original::proxy(State(original), request).await,
    };
    native_raw_json(axum::http::StatusCode::OK, body, request.headers())
}
