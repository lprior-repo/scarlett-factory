use super::*;

#[tokio::test]
async fn retired_endpoints_are_not_mounted() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    for (method, path) in [
        (Method::GET, "/web/config/providers/scarlett/credits"),
        (Method::GET, "/web/github/projects/example/sessions"),
        (Method::GET, "/web/integrations/platform/connect-tools"),
        (
            Method::GET,
            "/web/integrations/platform/connect-tools/tools",
        ),
        (Method::POST, "/__restart-active-workflow-runs"),
        (Method::POST, "/api/agents/example/generate-legacy"),
        (Method::POST, "/api/agents/example/generate/vnext"),
        (Method::POST, "/api/agents/example/stream/vnext"),
        (Method::POST, "/api/agents/example/stream/vnext/ui"),
        (Method::POST, "/api/agents/example/streamVNext"),
        (Method::POST, "/web/config/providers/scarlett/connect"),
        (Method::POST, "/web/github/projects/example/sessions"),
    ] {
        assert!(crate::units::contract::find(&method, path).is_none(), "{method} {path}");
        let (status, _, _) = raw(&router, method.clone(), path, None).await?;
        assert_eq!(status, StatusCode::NOT_FOUND, "{method} {path}");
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
