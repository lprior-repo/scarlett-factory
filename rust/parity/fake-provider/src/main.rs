// Fake model provider for isolated parity testing.
// Listens on FAKE_PROVIDER_PORT (default 4131) and responds to model API calls
// with deterministic synthetic responses derived from the request.

use axum::{
    extract::State,
    http::{Method, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post, Router},
};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::env;
use std::net::SocketAddr;
use std::sync::Arc;

const CREATED_AT: i64 = 1_700_000_000;

#[derive(Clone)]
struct ProviderState {
    log_path: Option<String>,
}

fn digest(value: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(value.as_bytes());
    let result = hasher.finalize();
    hex::encode(result).chars().take(20).collect()
}

fn extract_user_text(request: &Value) -> String {
    if let Some(input) = request.get("input") {
        if let Some(text) = input.as_str() {
            return text.to_string();
        }
        if let Some(messages) = input.as_array() {
            for msg in messages.iter().rev() {
                if let Some(role) = msg.get("role").and_then(|r| r.as_str()) {
                    if role == "user" {
                        if let Some(content) = msg.get("content").and_then(|c| c.as_str()) {
                            return content.to_string();
                        }
                    }
                }
            }
        }
    }
    if let Some(messages) = request.get("messages").and_then(|m| m.as_array()) {
        for msg in messages.iter().rev() {
            if let Some(role) = msg.get("role").and_then(|r| r.as_str()) {
                if role == "user" {
                    if let Some(content) = msg.get("content").and_then(|c| c.as_str()) {
                        return content.to_string();
                    }
                }
            }
        }
    }
    String::new()
}

async fn handle_request(
    State(state): State<ProviderState>,
    request: axum::extract::Request,
) -> Response {
    let method = request.method();
    let path = request.uri().path().to_string();

    let body = if let Ok(bytes) = request.body().bytes().await {
        let text = String::from_utf8_lossy(&bytes).to_string();
        if text.is_empty() {
            Value::Null
        } else {
            match serde_json::from_str(&text) {
                Ok(v) => v,
                Err(_) => Value::String(text),
            }
        }
    } else {
        Value::Null
    };

    if let Some(log_path) = &state.log_path {
        let log_line = format!(
            "{} {} {} {}\n",
            method,
            path,
            body.to_string().chars().take(200).collect::<String>(),
            CREATED_AT
        );
        if let Ok(mut file) = tokio::fs::OpenOptions::new()
            .append(true)
            .create(true)
            .open(log_path)
            .await
        {
            let _ = file.write_all(log_line.as_bytes()).await;
        }
    }

    if path == "/v1/models" && method == &Method::GET {
        handle_models()
    } else if path == "/v1/chat/completions" && method == &Method::POST {
        handle_chat(body, &state)
    } else if path == "/v1/completions" && method == &Method::POST {
        handle_completion(body, &state)
    } else if path == "/responses" && method == &Method::POST {
        handle_responses(body, &state)
    } else if path == "/health" {
        Response::builder()
            .status(StatusCode::OK)
            .body("ok".into())
            .unwrap()
    } else {
        Response::builder()
            .status(StatusCode::NOT_FOUND)
            .header("content-type", "application/json")
            .body(
                serde_json::json!({"error": "not_found", "path": path})
                    .to_string()
                    .into(),
            )
            .unwrap()
    }
}

fn handle_models() -> Response {
    let body = serde_json::json!({
        "object": "list",
        "data": [
            {"id": "fake-model", "object": "model", "created": CREATED_AT},
            {"id": "fake-chat", "object": "model", "created": CREATED_AT}
        ]
    });
    Response::builder()
        .status(StatusCode::OK)
        .header("content-type", "application/json")
        .body(body.to_string().into())
        .unwrap()
}

fn handle_chat(body: Value, state: &ProviderState) -> Response {
    let text = extract_user_text(&body);
    let response_text = format!("oracle:{}", text);
    let response = serde_json::json!({
        "id": format!("chat-{}", digest(&text)),
        "object": "chat.completion",
        "created": CREATED_AT,
        "model": "fake-chat",
        "choices": [{
            "index": 0,
            "message": {"role": "assistant", "content": response_text},
            "finish_reason": "stop"
        }],
        "usage": {
            "prompt_tokens": text.len(),
            "completion_tokens": response_text.len(),
            "total_tokens": text.len() + response_text.len()
        }
    });
    Response::builder()
        .status(StatusCode::OK)
        .header("content-type", "application/json")
        .body(response.to_string().into())
        .unwrap()
}

fn handle_completion(body: Value, state: &ProviderState) -> Response {
    let text = extract_user_text(&body);
    let response_text = format!("oracle:{}", text);
    let response = serde_json::json!({
        "id": format!("cmp-{}", digest(&text)),
        "object": "text_completion",
        "created": CREATED_AT,
        "model": "fake-model",
        "choices": [{
            "text": response_text,
            "index": 0,
            "finish_reason": "stop"
        }],
        "usage": {
            "prompt_tokens": text.len(),
            "completion_tokens": response_text.len(),
            "total_tokens": text.len() + response_text.len()
        }
    });
    Response::builder()
        .status(StatusCode::OK)
        .header("content-type", "application/json")
        .body(response.to_string().into())
        .unwrap()
}

fn handle_responses(body: Value, state: &ProviderState) -> Response {
    let text = extract_user_text(&body);
    let response_text = format!("oracle:{}", text);
    let response = serde_json::json!({
        "id": format!("resp-{}", digest(&text)),
        "object": "response",
        "created": CREATED_AT,
        "model": "fake-model",
        "output": [{"type": "text", "text": response_text}]
    });
    Response::builder()
        .status(StatusCode::OK)
        .header("content-type", "application/json")
        .body(response.to_string().into())
        .unwrap()
}

#[tokio::main]
async fn main() {
    let port: u16 = env::var("FAKE_PROVIDER_PORT")
        .ok()
        .and_then(|p| p.parse().ok())
        .unwrap_or(4131);
    let log_path = env::var("FAKE_PROVIDER_LOG").ok();

    let state = ProviderState { log_path };
    let app = Router::new()
        .route("/health", get(|| async { "ok" }))
        .route("/v1/models", get(handle_request))
        .route("/v1/chat/completions", post(handle_request))
        .route("/v1/completions", post(handle_request))
        .route("/responses", post(handle_request))
        .with_state(state);

    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let listener = tokio::net::TcpListener::bind(addr).await.unwrap();
    println!("fake-provider listening on {}", addr);
    axum::serve(listener, app).await.unwrap();
}