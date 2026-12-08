//! Agent controller API handler (stub for isolated replays).

use axum::body::Body;
use axum::extract::Request;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde_json::{Value, json};
use sqlx::PgPool;

/// List all agent controllers.
pub fn list_controllers() -> (StatusCode, Value) {
    (StatusCode::OK, json!({}))
}

/// Get session state for a controller.
pub async fn get_session_state(
    pool: &PgPool,
    controller_id: &str,
    session_id: &str,
) -> (StatusCode, Value) {
    let _ = (pool, controller_id, session_id);
    (StatusCode::OK, json!({}))
}

/// Set session state for a controller.
pub async fn set_session_state(
    pool: &PgPool,
    controller_id: &str,
    session_id: &str,
    state: Value,
) -> (StatusCode, Value) {
    let _ = (pool, controller_id, session_id, state);
    (StatusCode::OK, json!({}))
}

/// List active runs for a controller.
pub fn list_active_runs(controller_id: &str) -> (StatusCode, Value) {
    let _ = controller_id;
    (StatusCode::OK, json!({}))
}

/// List threads for a controller.
pub async fn list_threads(
    pool: &PgPool,
    controller_id: &str,
    agent_id: &str,
) -> (StatusCode, Value) {
    let _ = (pool, controller_id, agent_id);
    (StatusCode::OK, json!({}))
}

/// List models for a controller.
pub fn list_models(controller_id: &str) -> (StatusCode, Value) {
    let _ = controller_id;
    (StatusCode::OK, json!({}))
}

/// List modes for a controller.
pub fn list_modes(controller_id: &str) -> (StatusCode, Value) {
    let _ = controller_id;
    (StatusCode::OK, json!({}))
}

/// Get workspace status for a controller.
pub fn workspace_status(controller_id: &str) -> (StatusCode, Value) {
    let _ = controller_id;
    (StatusCode::OK, json!({}))
}

/// Generic handle function for all agent controller routes.
pub async fn handle(request: Request<Body>) -> Response {
    let _ = request;
    axum::Json(json!({})).into_response()
}