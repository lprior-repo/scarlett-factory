use axum::Router;
use axum::extract::Request;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::get;
use axum::routing::post;
use serde_json::Value;

use crate::FixtureResponse;
use crate::Fixtures;
use crate::LoopbackError;
use crate::wire;

const MAX_BODY_BYTES: usize = 4 * 1024 * 1024;

pub async fn serve(
    listener: tokio::net::TcpListener,
    fixtures: Fixtures,
) -> Result<(), LoopbackError> {
    let app = Router::new()
        .route("/v1/models", get(models))
        .route("/v1/chat/completions", post(chat))
        .fallback(unknown_path)
        .with_state(fixtures);
    axum::serve(listener, app)
        .await
        .map_err(|source| LoopbackError::Serve { source })
}

async fn models(State(fixtures): State<Fixtures>) -> Response {
    wire::json_response(StatusCode::OK, wire::models_list(&fixtures.model_ids()))
}

async fn chat(State(fixtures): State<Fixtures>, request: Request) -> Response {
    let body_bytes = match axum::body::to_bytes(request.into_body(), MAX_BODY_BYTES).await {
        Ok(bytes) => bytes,
        Err(_) => {
            return wire::error_response(
                StatusCode::BAD_REQUEST,
                "request body exceeds the loopback limit",
                "invalid_request_error",
                Some("body_too_large"),
                None,
            );
        }
    };
    let body: Value = match serde_json::from_slice(&body_bytes) {
        Ok(value) => value,
        Err(_) => {
            return wire::error_response(
                StatusCode::BAD_REQUEST,
                "request body is not valid JSON",
                "invalid_request_error",
                Some("invalid_json"),
                None,
            );
        }
    };
    let Some(entry) = fixtures.find(&body) else {
        return wire::error_response(
            StatusCode::NOT_FOUND,
            "no fixture matches the request",
            "invalid_request_error",
            Some("fixture_not_found"),
            None,
        );
    };
    respond(entry.response())
}

fn respond(response: &FixtureResponse) -> Response {
    match response {
        FixtureResponse::Stream { chunks } => wire::sse_response(wire::sse_stream(chunks)),
        FixtureResponse::Completion { completion } => {
            wire::json_response(StatusCode::OK, completion.clone())
        }
        FixtureResponse::Error {
            status,
            message,
            error_type,
            code,
            param,
        } => wire::json_response(
            wire::status_code(*status),
            wire::error_body(message, error_type, code.as_deref(), param.as_deref()),
        ),
    }
}

async fn unknown_path(request: Request) -> Response {
    let path = request.uri().path().to_owned();
    wire::error_response(
        StatusCode::NOT_FOUND,
        &format!("unsupported path: {path}"),
        "invalid_request_error",
        Some("not_found"),
        None,
    )
}
