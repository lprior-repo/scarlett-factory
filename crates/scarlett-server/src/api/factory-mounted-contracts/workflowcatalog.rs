use super::*;

#[tokio::test]
async fn saved_workflow_is_discovered_live_and_removed_from_both_catalog_views() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let definition = json!({
        "id": "mounted-live-catalog-workflow",
        "description": "First saved description",
        "inputSchema": {"type": "object", "properties": {"prompt": {"type": "string"}}},
        "outputSchema": {"type": "object", "properties": {"text": {"type": "string"}}},
        "graph": [{
            "type": "tool",
            "id": "pause",
            "toolId": "list-available-agents",
            "description": "Wait",
            "inputSchema": {"type": "object"},
            "outputSchema": {"type": "object"}
        }]
    });

    let (status, response) = send(
        &router,
        Method::POST,
        "/api/stored/workflows",
        Some(definition.clone()),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{response}");
    assert_eq!(response["id"], definition["id"]);

    let (status, discovered) = send(&router, Method::GET, "/api/workflows", None).await?;
    assert_eq!(status, StatusCode::OK, "{discovered}");
    let workflow = &discovered["mounted-live-catalog-workflow"];
    assert_eq!(workflow["name"], "mounted-live-catalog-workflow");
    assert_eq!(workflow["description"], "First saved description");
    assert_eq!(workflow["origin"], "dynamic");
    assert_eq!(workflow["stepGraph"], definition["graph"]);
    assert_eq!(workflow["steps"]["pause"]["id"], "pause");
    assert_eq!(workflow["steps"]["pause"]["description"], "Wait");
    assert_eq!(
        workflow["steps"]["pause"]["inputSchema"],
        json!({"type": "object"}).to_string()
    );
    assert_eq!(workflow["steps"]["pause"]["isWorkflow"], Value::Null);
    assert_eq!(workflow["allSteps"]["pause"]["isWorkflow"], false);
    assert_eq!(workflow["allSteps"]["pause"]["id"], "pause");
    assert_eq!(
        workflow["inputSchema"],
        definition["inputSchema"].to_string()
    );
    assert_eq!(
        workflow["outputSchema"],
        definition["outputSchema"].to_string()
    );

    let (status, route_detail) = send(
        &router,
        Method::GET,
        "/api/workflows/mounted-live-catalog-workflow",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{route_detail}");
    assert_eq!(&route_detail, workflow);
    let (status, route_builder) = send(
        &router,
        Method::POST,
        "/api/agents/workflow-builder/tools/list-available-workflows/execute",
        Some(json!({"data": {}})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{route_builder}");
    assert!(
        route_builder["workflows"]
            .as_array()
            .is_some_and(|workflows| {
                workflows.iter().any(|item| {
                    item["id"] == "mounted-live-catalog-workflow"
                        && item["description"] == "First saved description"
                        && item["inputSchema"] == definition["inputSchema"]
                        && item["outputSchema"] == definition["outputSchema"]
                })
            })
    );

    let updated = json!({
        "id": "mounted-live-catalog-workflow",
        "description": "Updated saved description",
        "inputSchema": definition["inputSchema"],
        "outputSchema": definition["outputSchema"],
        "graph": [{
            "type": "tool",
            "id": "pause",
            "toolId": "list-available-agents",
            "description": "Wait longer",
            "inputSchema": {"type": "object"},
            "outputSchema": {"type": "object"}
        }]
    });
    let (status, response) = send(
        &router,
        Method::POST,
        "/api/stored/workflows",
        Some(updated.clone()),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{response}");
    let (status, detail) = send(
        &router,
        Method::GET,
        "/api/workflows/mounted-live-catalog-workflow",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{detail}");
    assert_eq!(detail["description"], "Updated saved description");
    assert_eq!(detail["stepGraph"], updated["graph"]);
    assert_eq!(detail["steps"]["pause"]["description"], "Wait longer");
    assert_eq!(detail["steps"]["pause"]["isWorkflow"], Value::Null);
    assert_eq!(detail["allSteps"]["pause"]["isWorkflow"], false);
    sqlx::query("UPDATE scarlett_workflow_definitions SET status='archived' WHERE id=$1")
        .bind("mounted-live-catalog-workflow")
        .execute(&fx.pool)
        .await?;
    let (status, archived_detail) = send(
        &router,
        Method::GET,
        "/api/workflows/mounted-live-catalog-workflow",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{archived_detail}");
    let (status, archived_list) = send(&router, Method::GET, "/api/workflows", None).await?;
    assert_eq!(status, StatusCode::OK, "{archived_list}");
    assert!(archived_list.get("mounted-live-catalog-workflow").is_none());
    let (status, archived_builder) = send(
        &router,
        Method::POST,
        "/api/agents/workflow-builder/tools/list-available-workflows/execute",
        Some(json!({"data": {}})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{archived_builder}");
    assert!(
        !archived_builder["workflows"]
            .as_array()
            .is_some_and(|workflows| {
                workflows
                    .iter()
                    .any(|item| item["id"] == "mounted-live-catalog-workflow")
            })
    );

    sqlx::query("UPDATE scarlett_workflow_definitions SET status='active' WHERE id=$1")
        .bind("mounted-live-catalog-workflow")
        .execute(&fx.pool)
        .await?;
    let (status, response) = send(
        &router,
        Method::DELETE,
        "/api/stored/workflows/mounted-live-catalog-workflow",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{response}");
    let (status, detail) = send(
        &router,
        Method::GET,
        "/api/workflows/mounted-live-catalog-workflow",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{detail}");
    let (status, route_list) = send(&router, Method::GET, "/api/workflows", None).await?;
    assert_eq!(status, StatusCode::OK, "{route_list}");
    assert!(route_list.get("mounted-live-catalog-workflow").is_none());
    let (status, route_builder) = send(
        &router,
        Method::POST,
        "/api/agents/workflow-builder/tools/list-available-workflows/execute",
        Some(json!({"data": {}})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{route_builder}");
    assert!(
        !route_builder["workflows"]
            .as_array()
            .is_some_and(|workflows| {
                workflows
                    .iter()
                    .any(|item| item["id"] == "mounted-live-catalog-workflow")
            })
    );
    Ok(())
}
