use super::*;
#[tokio::test]
async fn builder_unknown_action_is_rejected_with_action_specific_error() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;

    let (status, body) = send(
        &router,
        Method::GET,
        "/api/agent-builder/no-such-action",
        None,
    )
    .await?;

    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        body,
        json!({"error": "Invalid agent-builder action: no-such-action. Valid actions are: merge-template, workflow-builder"})
    );

    Ok(())
}

#[tokio::test]
async fn builder_action_catalog_returns_processor_definitions() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;

    let (status, body) = send(&router, Method::GET, "/api/agent-builder", None).await?;

    assert_eq!(status, StatusCode::OK);
    let actions = body
        .as_object()
        .expect("action catalog is keyed by action id");
    assert_eq!(actions.len(), 2);

    let input = &body["code-agent-input-processor"];
    assert_eq!(input["name"], json!("code-agent-input-processor"));
    assert_eq!(input["origin"], json!("code"));
    assert_eq!(input["isProcessorWorkflow"], json!(true));
    assert_eq!(input["steps"].as_object().unwrap().len(), 9);
    assert_eq!(input["stepGraph"].as_array().unwrap().len(), 9);
    assert_eq!(
        input["steps"]["processor:task-state"]["component"],
        json!("PROCESSOR")
    );
    assert_eq!(
        input["steps"]["processor:task-state"]["id"],
        json!("processor:task-state")
    );
    assert_eq!(
        input["allSteps"]["processor:task-state"]["id"],
        json!("processor:task-state")
    );
    assert_eq!(
        input["stepGraph"][0]["step"]["id"],
        json!("processor:task-state")
    );

    let output = &body["code-agent-output-processor"];
    assert_eq!(output["name"], json!("code-agent-output-processor"));
    assert_eq!(output["origin"], json!("code"));
    assert_eq!(output["isProcessorWorkflow"], json!(true));
    assert_eq!(output["steps"].as_object().unwrap().len(), 2);
    assert_eq!(output["stepGraph"].as_array().unwrap().len(), 2);
    assert_eq!(
        output["steps"]["processor:cyber-refusal-handler"]["component"],
        json!("PROCESSOR")
    );
    assert_eq!(
        output["stepGraph"][0]["step"]["id"],
        json!("processor:cyber-refusal-handler")
    );

    Ok(())
}

#[tokio::test]
async fn builder_infrastructure_reports_provider_workspace_and_registry_state() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;

    let (status, body) = send(
        &router,
        Method::GET,
        "/api/editor/builder/infrastructure",
        None,
    )
    .await?;

    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body,
        json!({
            "channels": {"providers": []},
            "browser": {
                "type": null,
                "provider": null,
                "env": null,
                "registered": false,
                "availableProviders": [],
                "config": []
            },
            "workspace": {
                "type": null,
                "workspaceId": null,
                "name": null,
                "source": null,
                "registered": false,
                "hasFilesystem": false,
                "hasSandbox": false,
                "filesystemProvider": null,
                "sandboxProvider": null,
                "config": []
            },
            "registries": {"skillsSh": {"enabled": false}}
        })
    );

    Ok(())
}
