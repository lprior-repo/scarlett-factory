//! Native responses for Scarlett's local-auth state and empty channel registry.

use axum::extract::{Path, Request};
use axum::http::StatusCode;
use axum::response::Response;
use serde_json::json;

use super::{local_mutation_request, native_json};

/// Returns the public auth capability view exposed by LocalFactoryAuth.
pub(super) async fn capabilities(request: Request) -> Response {
    native_json(
        StatusCode::OK,
        json!({"enabled": true, "login": null}),
        request.headers(),
    )
}

/// LocalFactoryAuth has no getCurrentUser interface; the server returns null.
pub(super) async fn current_user(request: Request) -> Response {
    native_json(StatusCode::OK, serde_json::Value::Null, request.headers())
}

/// Scarlett's Mastra configuration registers no channel providers.
pub(super) async fn platforms(request: Request) -> Response {
    if !local_mutation_request(&request) {
        return native_json(
            StatusCode::UNAUTHORIZED, // LocalFactoryAuth rejects non-loopback origins.
            json!({"error": "unauthorized"}),
            request.headers(),
        );
    }
    native_json(StatusCode::OK, json!([]), request.headers())
}
/// LocalFactoryAuth has no registered channel platforms or installations.
pub(super) async fn installations(Path(platform): Path<String>, request: Request) -> Response {
    if !local_mutation_request(&request) {
        return native_json(
            StatusCode::UNAUTHORIZED,
            json!({"error": "unauthorized"}),
            request.headers(),
        );
    }
    native_json(
        StatusCode::NOT_FOUND,
        json!({"error": format!("Channel \"{platform}\" is not registered. Available: none")}),
        request.headers(),
    )
}
