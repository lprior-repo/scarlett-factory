use std::time::Duration;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Method, Request, StatusCode, header};
use axum::response::Response;
use serde_json::{Value, json};
use tokio::time::timeout;
use tower::ServiceExt as _;

use crate::units::observability_traces::delta_tests::{Fixture, fixture, router_for};

const REQUEST_LIMIT: Duration = Duration::from_secs(5);
const PROJECT_HEADER: &str = "00000000-0000-4000-8000-000000000001";
const WORKFLOW_BUILDER_EXECUTE: &str =
    "/api/agents/workflow-builder/tools/list-available-workflows/execute";
const NO_MEMORY_MESSAGE: &str = "Task tools require agent memory (a memory-backed thread). No task was recorded. Configure the agent with Memory to use the task list.";

async fn router() -> (Fixture, Router) {
    let fx = fixture().await.expect("start isolated fixture");
    let router = router_for(&fx).await.expect("build mounted router");
    (fx, router)
}

async fn send(router: &Router, method: Method, path: &str, body: Option<Value>) -> Response {
    let builder = Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method(method)
        .uri(path)
        .header(header::HOST, "localhost")
        .header(header::ORIGIN, "http://localhost")
        .header("x-scarlett-project", PROJECT_HEADER);
    let request = match body {
        Some(value) => builder
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(value.to_string()))
            .unwrap(),
        None => builder.body(Body::empty()).unwrap(),
    };
    timeout(REQUEST_LIMIT, router.clone().oneshot(request))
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

async fn assert_workflow_listing(router: &Router) {
    let response = send(
        router,
        Method::POST,
        WORKFLOW_BUILDER_EXECUTE,
        Some(json!({"data": {}})),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(body_json(response).await, workflows_listing());
}

#[tokio::test]
async fn builder_lists_registered_workflows_with_supported_input_contexts() {
    let (_fx, router) = router().await;
    assert_workflow_listing(&router).await;
    for payload in [
        json!({"data":{}}),
        json!({"data":null}),
        json!({"data":{},"requestContext":{"threadId":"t1"}}),
    ] {
        let response = send(
            &router,
            Method::POST,
            WORKFLOW_BUILDER_EXECUTE,
            Some(payload),
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(body_json(response).await, workflows_listing());
    }
}

#[tokio::test]
async fn missing_data_is_rejected_before_dispatch() {
    let (_fx, router) = router().await;
    let response = send(&router, Method::POST, WORKFLOW_BUILDER_EXECUTE, Some(json!({}))).await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        body_json(response).await,
        json!({"error": "Invalid request body", "issues": [{"field": "data", "message": "data is required"}]})
    );
}

#[tokio::test]
async fn non_object_root_is_rejected() {
    let (_fx, router) = router().await;
    let response = send(&router, Method::POST, WORKFLOW_BUILDER_EXECUTE, Some(json!([]))).await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        body_json(response).await,
        json!({"error": "Invalid request body", "issues": [{"field": "root", "message": "Invalid input: expected object, received array"}]})
    );
}

#[tokio::test]
async fn request_context_must_be_a_record() {
    let (_fx, router) = router().await;
    assert_workflow_listing(&router).await;
    let response = send(
        &router,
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
async fn unknown_agent_is_rejected() {
    let (_fx, router) = router().await;
    assert_workflow_listing(&router).await;
    let response = send(
        &router,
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
    let (_fx, router) = router().await;
    assert_workflow_listing(&router).await;
    let response = send(
        &router,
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
    let (_fx, router) = router().await;
    assert_workflow_listing(&router).await;
    let response = send(
        &router,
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
    let (_fx, router) = router().await;
    let response = send(
        &router,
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
    let (_fx, router) = router().await;
    let response = send(&router, Method::GET, WORKFLOW_BUILDER_EXECUTE, None).await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    assert_eq!(
        response.headers()[header::CONTENT_TYPE],
        "text/plain; charset=UTF-8"
    );
    assert_eq!(body_text(response).await, "404 Not Found");
}

#[tokio::test]
async fn assigned_task_tool_dispatches_without_memory() {
    let (_fx, router) = router().await;
    let response = send(
        &router,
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
async fn remote_host_is_unauthorized() {
    let (_fx, router) = router().await;
    let request = Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method(Method::POST)
        .uri(WORKFLOW_BUILDER_EXECUTE)
        .header(header::HOST, "example.invalid")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(json!({"data": {}}).to_string()))
        .unwrap();
    let response = timeout(REQUEST_LIMIT, router.oneshot(request))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(
        body_json(response).await,
        json!({"error": "Authentication required."})
    );
}
