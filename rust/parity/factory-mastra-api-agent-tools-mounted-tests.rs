use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Method, Request, StatusCode, header};
use axum::response::Response;
use serde_json::{Value, json};
use tokio::sync::{Notify, watch};
use tokio::time::timeout;
use tower::ServiceExt as _;

const REQUEST_LIMIT: Duration = Duration::from_secs(5);
const WORKFLOW_BUILDER_EXECUTE: &str =
    "/api/agents/workflow-builder/tools/list-available-workflows/execute";
const NO_MEMORY_MESSAGE: &str = "Task tools require agent memory (a memory-backed thread). No task was recorded. Configure the agent with Memory to use the task list.";

fn test_router() -> Router {
    let storage = crate::units::factory_mastra_api_agent_controller::test_support::storage_at(
        "postgres://postgres@127.0.0.1:5432/scarlett_agent_tools_mount_test",
    );
    let pool = storage.pool.clone();
    let (_shutdown, shutdown_rx) = watch::channel(false);
    crate::units::router(
        storage,
        Arc::default(),
        Arc::new(Notify::new()),
        crate::units::Original::Disabled,
        crate::units::DispatchRuntime::new(pool, shutdown_rx),
    )
}

async fn send(method: Method, path: &str, body: Option<Value>) -> Response {
    let builder = Request::builder()
        .method(method)
        .uri(path)
        .header(header::HOST, "localhost");
    let request = match body {
        Some(value) => builder
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(value.to_string()))
            .unwrap(),
        None => builder.body(Body::empty()).unwrap(),
    };
    timeout(REQUEST_LIMIT, test_router().oneshot(request))
        .await
        .unwrap()
        .unwrap()
}

async fn body_text(response: Response) -> String {
    let bytes = timeout(REQUEST_LIMIT, to_bytes(response.into_body(), 64 * 1024))
        .await
        .unwrap()
        .unwrap();
    String::from_utf8_lossy(&bytes).into_owned()
}

async fn body_json(response: Response) -> Value {
    let bytes = timeout(REQUEST_LIMIT, to_bytes(response.into_body(), 64 * 1024))
        .await
        .unwrap()
        .unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

fn workflows_listing() -> Value {
    json!({"workflows": [
        {"id": "code-agent-input-processor"},
        {"id": "code-agent-output-processor"}
    ]})
}

#[tokio::test]
async fn workflow_builder_execute_lists_workflows() {
    let response = send(
        Method::POST,
        WORKFLOW_BUILDER_EXECUTE,
        Some(json!({"data": {}})),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(body_json(response).await, workflows_listing());
}

#[tokio::test]
async fn null_data_passes_pinned_refine_and_serves_snapshot() {
    let response = send(
        Method::POST,
        WORKFLOW_BUILDER_EXECUTE,
        Some(json!({"data": null})),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        body_json(response).await,
        super::LISTING_SNAPSHOT["list-available-workflows"].clone()
    );
}

#[tokio::test]
async fn missing_data_is_rejected_before_dispatch() {
    let response = send(Method::POST, WORKFLOW_BUILDER_EXECUTE, Some(json!({}))).await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        body_json(response).await,
        json!({"error": "Invalid request body", "issues": [{"field": "data", "message": "data is required"}]})
    );
}

#[tokio::test]
async fn non_object_root_is_rejected() {
    let response = send(Method::POST, WORKFLOW_BUILDER_EXECUTE, Some(json!([]))).await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        body_json(response).await,
        json!({"error": "Invalid request body", "issues": [{"field": "root", "message": "Invalid input: expected object, received array"}]})
    );
}

#[tokio::test]
async fn request_context_must_be_a_record() {
    let response = send(
        Method::POST,
        WORKFLOW_BUILDER_EXECUTE,
        Some(json!({"data": {}, "requestContext": 5})),
    )
    .await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        body_json(response).await,
        json!({"error": "Invalid request body", "issues": [{"field": "requestContext", "message": "Invalid input: expected record, received number"}]})
    );
}

#[tokio::test]
async fn record_request_context_is_accepted() {
    let response = send(
        Method::POST,
        WORKFLOW_BUILDER_EXECUTE,
        Some(json!({"data": {}, "requestContext": {"threadId": "t1"}})),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(body_json(response).await, workflows_listing());
}

#[tokio::test]
async fn unknown_agent_is_rejected() {
    let response = send(
        Method::POST,
        "/api/agents/no-such-agent/tools/list-available-workflows/execute",
        Some(json!({"data": {}})),
    )
    .await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    assert_eq!(
        body_json(response).await,
        json!({"error": "Agent with id no-such-agent not found"})
    );
}

#[tokio::test]
async fn unknown_tool_for_known_agent_is_rejected() {
    let response = send(
        Method::POST,
        "/api/agents/code-agent/tools/no-such-tool/execute",
        Some(json!({"data": {}})),
    )
    .await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    assert_eq!(
        body_json(response).await,
        json!({"error": "Tool not found"})
    );
}

#[tokio::test]
async fn tool_not_assigned_to_agent_is_rejected() {
    let response = send(
        Method::POST,
        "/api/agents/workflow-builder/tools/task_check/execute",
        Some(json!({"data": {"id": "task-1"}})),
    )
    .await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    assert_eq!(
        body_json(response).await,
        json!({"error": "Tool not found"})
    );
}

#[tokio::test]
async fn listing_unassigned_to_agent_is_rejected() {
    let response = send(
        Method::POST,
        "/api/agents/code-agent/tools/list-available-workflows/execute",
        Some(json!({"data": {}})),
    )
    .await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    assert_eq!(
        body_json(response).await,
        json!({"error": "Tool not found"})
    );
}

#[tokio::test]
async fn non_post_method_hits_gate_not_found() {
    let response = send(Method::GET, WORKFLOW_BUILDER_EXECUTE, None).await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    assert_eq!(
        response.headers()[header::CONTENT_TYPE],
        "text/plain; charset=UTF-8"
    );
    assert_eq!(body_text(response).await, "404 Not Found");
}

#[tokio::test]
async fn assigned_task_tool_dispatches_without_memory() {
    let response = send(
        Method::POST,
        "/api/agents/code-agent/tools/task_check/execute",
        Some(json!({"data": {"id": "task-1"}})),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        body_json(response).await,
        json!({
            "content": NO_MEMORY_MESSAGE,
            "tasks": [],
            "summary": {"total": 0, "completed": 0, "inProgress": 0, "pending": 0, "incomplete": 0, "hasTasks": false, "allCompleted": false},
            "incompleteTasks": [],
            "isError": true
        })
    );
}

#[tokio::test]
async fn unsupported_assigned_tool_never_succeeds() {
    let response = send(
        Method::POST,
        "/api/agents/workflow-builder/tools/save-workflow/execute",
        Some(json!({"data": {"name": "x"}})),
    )
    .await;
    assert_eq!(response.status(), StatusCode::NOT_IMPLEMENTED);
    assert_eq!(
        body_json(response).await,
        json!({"error": "native_route_unavailable"})
    );
}

#[tokio::test]
async fn remote_host_is_unauthorized() {
    let request = Request::builder()
        .method(Method::POST)
        .uri(WORKFLOW_BUILDER_EXECUTE)
        .header(header::HOST, "example.invalid")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(json!({"data": {}}).to_string()))
        .unwrap();
    let response = timeout(REQUEST_LIMIT, test_router().oneshot(request))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(body_json(response).await, json!({"error": "unauthorized"}));
}
