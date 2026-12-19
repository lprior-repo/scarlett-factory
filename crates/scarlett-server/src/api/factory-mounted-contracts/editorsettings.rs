use super::*;

#[tokio::test]
async fn editor_builder_models_and_settings_report_unconfigured_defaults() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;

    let (status, builder_settings) =
        send(&router, Method::GET, "/api/editor/builder/settings", None).await?;
    assert_eq!(status, StatusCode::OK, "{builder_settings}");
    assert_eq!(
        builder_settings,
        json!({"enabled":false,"modelPolicy":{"active":false}})
    );

    let (status, workflow_settings) = send(
        &router,
        Method::GET,
        "/api/editor/workflow-builder/settings",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{workflow_settings}");
    assert_eq!(workflow_settings, json!({"enabled":false}));

    let (status, available_models) = send(
        &router,
        Method::GET,
        "/api/editor/builder/models/available",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{available_models}");
    assert_eq!(available_models, json!({"providers":[]}));
    Ok(())
}

#[tokio::test]
async fn workflow_builder_stream_valid_body_returns_disabled_error_without_provider_call()
-> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;

    let (status, invalid_body) = send(
        &router,
        Method::POST,
        "/api/editor/workflow-builder/stream",
        Some(json!({})),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{invalid_body}");
    assert_eq!(
        invalid_body,
        json!({
            "error":"Invalid request body",
            "issues":[{"field":"messages","message":"Invalid input"}]
        })
    );

    let (status, disabled) = send(
        &router,
        Method::POST,
        "/api/editor/workflow-builder/stream",
        Some(json!({"messages":[{"role":"user","content":"Create a workflow"}],"model":"openai/gpt-4o-mini"})),
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{disabled}");
    assert_eq!(disabled, json!({"error":"Workflow builder is not enabled"}));
    Ok(())
}
