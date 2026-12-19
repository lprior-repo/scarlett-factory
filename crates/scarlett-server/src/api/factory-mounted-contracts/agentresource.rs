use super::*;

#[path = "assignedskill.rs"]
mod assignedskill;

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
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{body}");
    assert_eq!(body, json!({"error": "Editor is not configured"}));
    Ok(())
}
