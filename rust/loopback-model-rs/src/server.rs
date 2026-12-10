use axum::Router;
use axum::extract::Request;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::get;
use axum::routing::post;
use serde_json::Value;
use std::sync::Arc;
use std::sync::Mutex;

use crate::FixtureResponse;
use crate::Fixtures;
use crate::LoopbackError;
use crate::wire;

const MAX_BODY_BYTES: usize = 4 * 1024 * 1024;

struct Shared {
    fixtures: Fixtures,
    used: Mutex<Vec<usize>>,
}

pub async fn serve(
    listener: tokio::net::TcpListener,
    fixtures: Fixtures,
) -> Result<(), LoopbackError> {
    let shared = Arc::new(Shared {
        used: Mutex::new(vec![0; fixtures.len()]),
        fixtures,
    });
    let app = Router::new()
        .route("/v1/models", get(models))
        .route("/v1/chat/completions", post(chat))
        .fallback(unknown_path)
        .with_state(shared);
    axum::serve(listener, app)
        .await
        .map_err(|source| LoopbackError::Serve { source })
}

async fn models(State(shared): State<Arc<Shared>>) -> Response {
    wire::json_response(
        StatusCode::OK,
        wire::models_list(&shared.fixtures.model_ids()),
    )
}

async fn chat(State(shared): State<Arc<Shared>>, request: Request) -> Response {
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
    let index = {
        let mut used = match shared.used.lock() {
            Ok(used) => used,
            Err(_) => {
                return wire::error_response(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "fixture use counter is poisoned",
                    "server_error",
                    None,
                    None,
                );
            }
        };
        shared.fixtures.find_taking(&body, &mut used)
    };
    let Some(index) = index else {
        return wire::error_response(
            StatusCode::NOT_FOUND,
            "no fixture matches the request",
            "invalid_request_error",
            Some("fixture_not_found"),
            None,
        );
    };
    let delay = shared.fixtures.delay_at(index);
    if delay > 0 {
        tokio::time::sleep(std::time::Duration::from_millis(delay)).await;
    }
    respond(shared.fixtures.response_at(index))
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
