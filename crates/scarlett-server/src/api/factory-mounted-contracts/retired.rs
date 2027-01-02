use super::*;

#[tokio::test]
async fn retired_endpoints_are_not_mounted() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    for (method, path) in [
        (Method::DELETE, "/api/memory/network/threads/example"),
        (Method::DELETE, "/api/workspaces/example/fs/delete"),
        (Method::GET, "/api/memory/network/status"),
        (Method::GET, "/api/memory/network/threads"),
        (Method::GET, "/api/memory/network/threads/example"),
        (Method::GET, "/api/memory/network/threads/example/messages"),
        (Method::GET, "/api/workspaces/example/fs/list"),
        (Method::GET, "/api/workspaces/example/fs/read"),
        (Method::GET, "/api/workspaces/example/fs/stat"),
        (Method::GET, "/web/config/providers/scarlett/credits"),
        (Method::GET, "/web/github/projects/example/sessions"),
        (Method::GET, "/web/integrations/platform/connect-tools"),
        (
            Method::GET,
            "/web/integrations/platform/connect-tools/tools",
        ),
        (Method::PATCH, "/api/memory/network/threads/example"),
        (Method::POST, "/__restart-active-workflow-runs"),
        (
            Method::POST,
            "/api/agent-builder/example/observe-stream-legacy",
        ),
        (Method::POST, "/api/agent-builder/example/resume-async"),
        (Method::POST, "/api/agent-builder/example/resume-no-wait"),
        (Method::POST, "/api/agent-builder/example/resume-stream"),
        (Method::POST, "/api/agent-builder/example/start-async"),
        (Method::POST, "/api/agent-builder/example/stream-legacy"),
        (Method::POST, "/api/agents/example/generate-legacy"),
        (Method::POST, "/api/agents/example/generate/vnext"),
        (Method::POST, "/api/agents/example/listen"),
        (Method::POST, "/api/agents/example/queue-message"),
        (Method::POST, "/api/agents/example/queue-signal"),
        (Method::POST, "/api/agents/example/runs/example/abort"),
        (Method::POST, "/api/agents/example/send-message"),
        (Method::POST, "/api/agents/example/speak"),
        (Method::POST, "/api/agents/example/resume-stream"),
        (Method::POST, "/api/agents/example/resume-stream-until-idle"),
        (Method::POST, "/api/agents/example/send-tool-approval"),
        (Method::POST, "/api/agents/example/stream-legacy"),
        (Method::POST, "/api/agents/example/stream/vnext"),
        (Method::POST, "/api/agents/example/stream/vnext/ui"),
        (Method::POST, "/api/agents/example/streamVNext"),
        (Method::POST, "/api/agents/example/threads/subscribe"),
        (Method::POST, "/api/memory/network/messages/delete"),
        (Method::POST, "/api/memory/network/save-messages"),
        (Method::POST, "/api/memory/network/threads"),
        (Method::POST, "/api/workflows/example/observe-stream-legacy"),
        (Method::POST, "/api/workflows/example/restart-async"),
        (Method::POST, "/api/workflows/example/resume-async"),
        (Method::POST, "/api/workflows/example/resume-no-wait"),
        (Method::POST, "/api/workflows/example/resume-stream"),
        (Method::POST, "/api/workflows/example/start-async"),
        (Method::POST, "/api/workflows/example/stream-legacy"),
        (Method::POST, "/api/workflows/example/time-travel-async"),
        (Method::POST, "/api/workspaces/example/fs/mkdir"),
        (Method::POST, "/api/workspaces/example/fs/write"),
        (Method::POST, "/api/workspaces/example/index"),
        (Method::POST, "/web/config/providers/scarlett/connect"),
        (Method::POST, "/web/github/projects/example/sessions"),
    ] {
        let (status, _, body) = raw(&router, method.clone(), path, None).await?;
        let Some(operation) = crate::units::parity::find(&method, path) else {
            assert_eq!(status, StatusCode::NOT_FOUND, "{method} {path}");
            continue;
        };
        assert_eq!(
            operation.state,
            crate::units::parity::State::Typed501,
            "{method} {path} is still mounted"
        );
        assert_eq!(status, StatusCode::NOT_IMPLEMENTED, "{method} {path}");
        let body: Value = serde_json::from_slice(&body)?;
        let expected = match operation.family {
            crate::units::parity::Family::Mastra => json!({
                "error": "Not implemented",
                "operation": operation.operation,
                "slice": operation.slice
            }),
            crate::units::parity::Family::Fabro => json!({
                "errors": [{
                    "status": StatusCode::NOT_IMPLEMENTED.as_u16(),
                    "title": "Not Implemented",
                    "detail": format!("{} is not implemented", operation.operation),
                    "code": "not_implemented",
                    "meta": {
                        "operation": operation.operation,
                        "slice": operation.slice
                    }
                }]
            }),
        };
        assert_eq!(body, expected, "{method} {path}");
    }
    Ok(())
}

#[tokio::test]
async fn time_travel_stream_requires_run_id_on_native_workflow() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let (status, body) = send(
        &router,
        Method::POST,
        "/api/workflows/code-agent-input-processor/time-travel-stream",
        Some(json!({})),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        body,
        json!({
            "error": "Invalid query parameters",
            "issues": [{
                "field": "runId",
                "message": "Invalid input: expected string, received undefined"
            }]
        })
    );
async fn deprecated_voice_aliases_answer_not_implemented() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    for (method, path) in [
        (Method::GET, "/api/agents/example/speakers"),
        (Method::POST, "/api/agents/example/listen"),
        (Method::POST, "/api/agents/example/speak"),
    ] {
        let (status, _, _) = raw(&router, method.clone(), path, None).await?;
        assert_eq!(status, StatusCode::NOT_IMPLEMENTED, "{method} {path}");
    }
    Ok(())
}

#[tokio::test]
async fn deprecated_stream_ui_validates_then_returns_deprecation_error() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let (status, body) = send(
        &router,
        Method::POST,
        "/api/agents/example/stream/ui",
        Some(json!({"messages":[]})),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"], "Argument \"messages\" is required");
    let (status, body) = send(
        &router,
        Method::POST,
        "/api/agents/example/stream/ui",
        Some(json!({})),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"], "Argument \"messages\" is required");
    let (status, body) = send(
        &router,
        Method::POST,
        "/api/agents/example/stream/ui",
        Some(json!({"messages":false})),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["issues"][0]["field"], "messages");
    let (status, body) = send(
        &router,
        Method::POST,
        "/api/agents/example/stream/ui",
        Some(json!({"messages":[{"role":"user","content":42}]})),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["issues"][0]["field"], "messages");
    let (status, body) = send(
        &router,
        Method::POST,
        "/api/agents/example/stream/ui",
        Some(json!({"messages":[{"role":"user","content":"hello"}]})),
    )
    .await?;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(
        body["error"],
        "This endpoint is deprecated. Please use the @legacy/ai-sdk package for uiMessage transformations"
    );
    Ok(())
}
