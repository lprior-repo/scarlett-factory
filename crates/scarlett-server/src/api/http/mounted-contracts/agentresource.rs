use super::*;

#[path = "assignedskill.rs"]
mod assignedskill;

#[tokio::test]
async fn stored_agent_tools_read_and_validate_before_dispatch() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let (status, created) = send(
        &router,
        Method::POST,
        "/api/stored/agents",
        Some(json!({
            "id":"agents-stored-tools",
            "name":"Stored tools",
            "instructions":"Use the assigned tools",
            "model":{"provider":"openai","name":"gpt-4o-mini"},
            "tools":{"custom":{"id":"custom","description":"Stored custom tool"}}
        })),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{created}");

    let (status, tool) = send(
        &router,
        Method::GET,
        "/api/agents/agents-stored-tools/tools/custom",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{tool}");
    assert_eq!(tool["id"], "custom");
    assert_eq!(tool["description"], "Stored custom tool");

    for path in [
        "/api/agents/agents-stored-tools/tools/missing",
        "/api/agents/absent/tools/custom",
    ] {
        let (status, body) = send(&router, Method::GET, path, None).await?;
        assert_eq!(status, StatusCode::NOT_FOUND, "{path}: {body}");
    }

    let execute = "/api/agents/agents-stored-tools/tools/custom/execute";
    let (status, body) = send(&router, Method::POST, execute, Some(json!({}))).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(
        body,
        json!({"error":"Invalid request body","issues":[{"field":"data","message":"data is required"}]})
    );
    let (status, body) = send(
        &router,
        Method::POST,
        execute,
        Some(json!({"data":{},"requestContext":"x"})),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["issues"][0]["field"], "requestContext");
    let (status, body) = send(&router, Method::POST, execute, Some(json!({"data":{}}))).await?;
    assert_eq!(status, StatusCode::NOT_IMPLEMENTED, "{body}");
    assert_eq!(body, json!({"error":"native_route_unavailable"}));

    let (status, body) = send(
        &router,
        Method::POST,
        "/api/agents/absent/tools/custom/execute",
        Some(json!({"data":{}})),
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert_eq!(body, json!({"error":"Agent with id absent not found"}));
    Ok(())
}

#[tokio::test]
async fn mounted_agent_skill_read_returns_the_skill_specific_not_found_contract() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;

    let (status, body) = send(
        &router,
        Method::GET,
        "/api/agents/code-agent/skills/missing-skill",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert_eq!(body, json!({"error": "Skill \"missing-skill\" not found"}));

    let (status, unknown_agent) = send(
        &router,
        Method::GET,
        "/api/agents/missing-agent/skills/missing-skill",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{unknown_agent}");
    assert_eq!(
        unknown_agent,
        json!({"error": "Agent with id missing-agent not found"})
    );
    Ok(())
}

#[tokio::test]
async fn mounted_agent_tool_detail_returns_assigned_tool_metadata_only() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;

    let (status, body) = send(
        &router,
        Method::GET,
        "/api/agents/code-agent/tools/task_write",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["id"], "task_write");
    assert_eq!(body["requireApproval"], false);
    let input_schema: Value = serde_json::from_str(body["inputSchema"].as_str().unwrap())?;
    let output_schema: Value = serde_json::from_str(body["outputSchema"].as_str().unwrap())?;
    assert_eq!(input_schema["json"]["type"], "object");
    assert_eq!(output_schema["json"]["type"], "object");
    assert!(body["description"].as_str().is_some_and(|description| {
        description.starts_with("Create and manage a structured task list")
    }));

    let (status, unassigned_tool) = send(
        &router,
        Method::GET,
        "/api/agents/workflow-builder/tools/task_write",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{unassigned_tool}");
    assert_eq!(unassigned_tool, json!({"error": "Tool not found"}));
    Ok(())
}

#[tokio::test]
async fn listed_agent_tools_resolve_by_id_with_the_advertised_schema() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let (status, agents) = send(&router, Method::GET, "/api/agents", None).await?;
    assert_eq!(status, StatusCode::OK);
    for agent in ["code-agent", "workflow-builder"] {
        let tools = agents[agent]["tools"].as_object().ok_or("missing tools")?;
        assert!(!tools.is_empty());
        for listed in tools.values() {
            let id = listed["id"].as_str().ok_or("missing tool id")?;
            let path = format!("/api/agents/{agent}/tools/{id}");
            let (status, detail) = send(&router, Method::GET, &path, None).await?;
            assert_eq!(status, StatusCode::OK, "{path}");
            for field in ["id", "description", "requireApproval", "inputSchema"] {
                assert_eq!(detail[field], listed[field], "{path}: {field}");
            }
            let schema: Value = serde_json::from_str(
                detail["inputSchema"]
                    .as_str()
                    .ok_or("missing input schema")?,
            )?;
            assert_eq!(schema["json"]["type"], "object", "{path}");
        }
    }
    Ok(())
}

#[tokio::test]
async fn mounted_tool_provider_usage_read_reports_unconfigured_registry() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;

    let (status, body) = send(
        &router,
        Method::GET,
        "/api/tool-providers/sample-tools/connections/sample-connection/usage",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");
    assert_eq!(body, json!({"error": "Editor is not configured"}));
    Ok(())
}
