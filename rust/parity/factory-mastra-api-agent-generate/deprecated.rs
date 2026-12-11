//! Deprecated agent stream routes. The original validates the body against the
//! shared execution schema, then refuses without looking the agent up or running it.

use axum::body::to_bytes;
use axum::extract::Request;
use axum::http::{HeaderMap, Method, StatusCode};
use axum::response::Response;
use mastra_contracts::v8_json_diagnostic::json_parse_error;
use serde_json::{Value, json};

use super::super::{local_mutation_request, native_json};
use super::completion::invalid_request;
use super::plain_not_found;

const BODY_LIMIT: usize = 4 * 1024 * 1024;

const UI_DEPRECATED: &str = "This endpoint is deprecated. Please use the @mastra/ai-sdk package to for uiMessage transformations";

/// `POST /api/agents/:agentId/streamVNext`: removed; the handler throws a 410.
pub(in super::super) async fn gone_stream_vnext(request: Request) -> Response {
    refuse(request, |headers| {
        native_json(
            StatusCode::GONE,
            json!({"error":"This endpoint is deprecated. Please use /stream instead."}),
            headers,
        )
    })
    .await
}

/// `POST /api/agents/:agentId/stream/ui` and `/stream/vnext/ui`: removed; the
/// handler reports a deprecated `MastraError`, which the server returns as 500.
pub(in super::super) async fn refused_stream_ui(request: Request) -> Response {
    refuse(request, |headers| {
        native_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error":UI_DEPRECATED}),
            headers,
        )
    })
    .await
}

async fn refuse(request: Request, respond: impl FnOnce(&HeaderMap) -> Response) -> Response {
    let headers = request.headers().clone();
    if !local_mutation_request(&request) {
        return native_json(
            StatusCode::UNAUTHORIZED,
            json!({"error":"unauthorized"}),
            &headers,
        );
    }
    if request.method() != Method::POST {
        return plain_not_found(&headers);
    }
    let bytes = match to_bytes(request.into_body(), BODY_LIMIT).await {
        Ok(bytes) => bytes,
        Err(_) => {
            return native_json(
                StatusCode::PAYLOAD_TOO_LARGE,
                json!({"error":"Request body too large"}),
                &headers,
            );
        }
    };
    let input = match serde_json::from_slice::<Value>(&bytes) {
        Ok(input) => input,
        Err(error) => {
            let text = String::from_utf8_lossy(&bytes);
            let message = json_parse_error(&text).unwrap_or_else(|| error.to_string());
            return invalid_request(&headers, "body", &message);
        }
    };
    match input.get("messages") {
        Some(Value::String(_) | Value::Array(_)) => respond(&headers),
        _ => invalid_request(&headers, "messages", "Invalid input"),
    }
}
