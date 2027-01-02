use super::*;

const CONTEXT_WORKFLOW: &str = "context-tool-workflow";

#[tokio::test]
async fn reserved_context_identity_selects_workflow_memory() -> TestResult {
    let fx = fixture().await?;
    scarlett_runtime::pg::workflow_schema::initialize_public_workflow_schema(&fx.pool).await?;
    let router = router(&fx);
    let definition = json!({
        "id":"identity-context-workflow", "inputSchema":{"type":"object"},
        "outputSchema":{"type":"object"},
        "graph":[{"type":"mapping","id":"identity","mapConfig":json!({
            "thread":{"requestContextPath":"ScarlettMemory.thread.id"},
            "resource":{"requestContextPath":"ScarlettMemory.resourceId"}
        }).to_string()}]
    });
    let (status, body) = send(&router, Method::POST, "/api/stored/workflows", Some(definition)).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = send(&router, Method::POST, "/api/tools/run-workflow/execute", Some(json!({
        "data":{"workflowId":"identity-context-workflow","inputData":{}},
        "requestContext":{"scarlett__threadId":"selected-thread","scarlett__resourceId":"selected-resource",
            "ScarlettMemory":{"thread":{"id":"other-thread"},"resourceId":"other-resource"}}
    }))).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["status"], "success");
    assert_eq!(body["result"]["thread"], "selected-thread");
    assert_eq!(body["result"]["resource"], "selected-resource");
    Ok(())
}

async fn seed_context_workflow(router: &Router) -> TestResult {
    let definition = json!({
        "id": CONTEXT_WORKFLOW,
        "inputSchema": {"type":"object","properties":{"name":{"type":"string"}},"required":["name"]},
        "outputSchema": {"type":"object","properties":{"greeting":{"type":"string"}},"required":["greeting"]},
        "requestContextSchema": {"type":"object","properties":{"region":{"type":"string"}},"required":["region"]},
        "graph": [{"type":"mapping","id":"format-greeting","mapConfig": json!({
            "greeting": {"template":"Hello, ${initData.name}!"}
        }).to_string()}]
    });
    let (status, saved) = send(router, Method::POST, "/api/stored/workflows", Some(definition)).await?;
    assert_eq!(status, StatusCode::OK, "{saved}");
    Ok(())
}

#[tokio::test]
async fn workflow_tool_step_preserves_caller_context() -> TestResult {
    let fx = fixture().await?;
    scarlett_runtime::pg::workflow_schema::initialize_public_workflow_schema(&fx.pool).await?;
    let router = router(&fx);
    let child = json!({
        "id":"context-child-workflow",
        "inputSchema":{"type":"object"},
        "outputSchema":{"type":"object"},
        "requestContextSchema":{"type":"object","required":["region"]},
        "graph":[{"type":"mapping","id":"read-region","mapConfig":json!({
            "region":{"requestContextPath":"region"}
        }).to_string()}]
    });
    let parent = json!({
        "id":"context-parent-workflow",
        "inputSchema":{"type":"object"},
        "outputSchema":{"type":"object"},
        "graph":[
            {"type":"mapping","id":"prepare","mapConfig":json!({
                "workflowId":{"value":"context-child-workflow"},
                "inputData":{"value":{}}
            }).to_string()},
            {"type":"tool","id":"call-child","toolId":"run-workflow"}
        ]
    });
    for definition in [child, parent] {
        let (status, body) = send(&router, Method::POST, "/api/stored/workflows", Some(definition)).await?;
        assert_eq!(status, StatusCode::OK, "{body}");
    }
    let (status, body) = send(
        &router, Method::POST, "/api/tools/run-workflow/execute",
        Some(json!({"data":{"workflowId":"context-parent-workflow","inputData":{}},
                    "requestContext":{"region":"north"}})),
    ).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["status"], "success", "{body}");
    assert_eq!(body["result"]["result"]["region"], "north", "{body}");
    Ok(())
}

#[tokio::test]
async fn tool_endpoint_forwards_request_context_into_workflow_run() -> TestResult {
    let fx = fixture().await?;
    scarlett_runtime::pg::workflow_schema::initialize_public_workflow_schema(&fx.pool).await?;
    let router = router(&fx);
    seed_context_workflow(&router).await?;
    let input = json!({"workflowId": CONTEXT_WORKFLOW, "inputData": {"name": "Ada"}});

    let (status, body) = send(
        &router,
        Method::POST,
        "/api/tools/run-workflow/execute",
        Some(json!({"data": input, "requestContext": {"region": "west"}})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["status"], "success");
    assert_eq!(body["result"]["greeting"], "Hello, Ada!");

    let (status, body) = send(
        &router,
        Method::POST,
        "/api/tools/run-workflow/execute",
        Some(json!({"data": input})),
    )
    .await?;
    assert_ne!(status, StatusCode::OK, "{body}");
    Ok(())
}
