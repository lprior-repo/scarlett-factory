use axum::{
    http::{HeaderMap, StatusCode},
    response::Response,
};
use factory_live_sessions::session_attach::ThreadRow;
use serde_json::{Value, json};

use super::{Original, Registry, controller_not_found, native_json};

async fn get_goal(
    registry: &Registry,
    session_id: &str,
    headers: &HeaderMap,
) -> Response {
    let exists = registry.resource_for(session_id).await.is_some();
    if !exists {
        return native_json(
            StatusCode::NOT_FOUND,
            json!({"error": format!(
                "No session \"{session_id}\" has been started. Create it with POST /agent-controller/:controllerId/sessions first."
            )}),
            headers,
        );
    }
    let goal = registry.goal_for_session(session_id).await;
    match goal {
        Some(goal) => native_json(StatusCode::OK, json!({"goal": goal}), headers),
        None => native_json(StatusCode::OK, json!({}), headers),
    }
}

async fn set_goal(
    registry: &Registry,
    session_id: &str,
    body: Option<&Value>,
    headers: &HeaderMap,
) -> Response {
    let exists = registry.resource_for(session_id).await.is_some();
    if !exists {
        return native_json(
            StatusCode::NOT_FOUND,
            json!({"error": format!(
                "No session \"{session_id}\" has been started. Create it with POST /agent-controller/:controllerId/sessions first."
            )}),
            headers,
        );
    }
    let Some(Value::Object(object)) = body else {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error": "Invalid request body", "issues": [{"field": "root", "message": "Invalid input: expected object, received undefined"}]}),
            headers,
        );
    };
    let objective = object.get("objective");
    let has_valid_objective = objective.is_some_and(Value::is_string);
    if !has_valid_objective {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error": "Invalid request body", "issues": [{"field": "objective", "message": "Invalid input: expected string, received undefined"}]}),
            headers,
        );
    }
    let thread = ThreadRow {
        id: "goal-thread".to_owned(),
        resource_id: "local".to_owned(),
        updated_at_ms: 0,
        metadata: serde_json::Map::new(),
    };
    let goal = registry
        .set_goal(
            session_id,
            &thread,
            objective.as_ref().unwrap().as_str().unwrap(),
            object.get("judgeModelId").and_then(Value::as_str),
            object.get("maxRuns").and_then(Value::as_i64),
        )
        .await;
    native_json(StatusCode::OK, json!({"goal": goal}), headers)
}

async fn update_goal(
    registry: &Registry,
    session_id: &str,
    body: Option<&Value>,
    headers: &HeaderMap,
) -> Response {
    let exists = registry.resource_for(session_id).await.is_some();
    if !exists {
        return native_json(
            StatusCode::NOT_FOUND,
            json!({"error": format!(
                "No session \"{session_id}\" has been started. Create it with POST /agent-controller/:controllerId/sessions first."
            )}),
            headers,
        );
    }
    let Some(Value::Object(object)) = body else {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error": "Invalid request body", "issues": [{"field": "root", "message": "Invalid input: expected object, received undefined"}]}),
            headers,
        );
    };
    if let Some(Value::String(status)) = object.get("status")
        && status != "active" && status != "paused" && status != "done"
    {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error": "Invalid request body", "issues": [{"field": "status", "message": "Invalid option: expected one of \"active\"|\"paused\"|\"done\""}]}),
            headers,
        );
    }
    let goal = registry
        .update_goal_options(
            session_id,
            object.get("judgeModelId").and_then(Value::as_str),
            object.get("maxRuns").and_then(Value::as_i64),
            object.get("status").and_then(Value::as_str),
        )
        .await;
    native_json(StatusCode::OK, json!({"goal": goal}), headers)
}

async fn clear_goal(
    registry: &Registry,
    session_id: &str,
    headers: &HeaderMap,
) -> Response {
    let exists = registry.resource_for(session_id).await.is_some();
    if !exists {
        return native_json(
            StatusCode::NOT_FOUND,
            json!({"error": format!(
                "No session \"{session_id}\" has been started. Create it with POST /agent-controller/:controllerId/sessions first."
            )}),
            headers,
        );
    }
    registry.clear_goal(session_id).await;
    native_json(StatusCode::OK, json!({"ok": true}), headers)
}

pub(super) async fn handle(
    _original_state: Original,
    registry: &Registry,
    controller: &str,
    session_id: &str,
    method: axum::http::Method,
    body: Option<&Value>,
    headers: &HeaderMap,
) -> Response {
    if controller != "code" {
        return native_json(
            StatusCode::NOT_FOUND,
            controller_not_found(controller),
            headers,
        );
    }
    match method {
        axum::http::Method::GET => get_goal(registry, session_id, headers).await,
        axum::http::Method::POST => set_goal(registry, session_id, body, headers).await,
        axum::http::Method::PUT => update_goal(registry, session_id, body, headers).await,
        axum::http::Method::DELETE => clear_goal(registry, session_id, headers).await,
        _ => native_json(StatusCode::METHOD_NOT_ALLOWED, json!({"error": "Method not allowed"}), headers),
    }
}
