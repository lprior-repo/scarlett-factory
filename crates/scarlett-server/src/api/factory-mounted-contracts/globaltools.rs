use super::*;

#[tokio::test]
async fn global_tools_list_detail_and_execute_return_supported_data() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;

    let (status, tools) = send(&router, Method::GET, "/api/tools", None).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(tools["view"]["id"], "view");
    assert!(
        tools["view"]["description"]
            .as_str()
            .is_some_and(|description| description.contains("Read a file"))
    );
    assert_eq!(
        tools["list-available-workflows"]["id"],
        "list-available-workflows"
    );

    let (status, tool) = send(&router, Method::GET, "/api/tools/view", None).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(tool["id"], "view");
    let input_schema: Value =
        serde_json::from_str(tool["inputSchema"].as_str().ok_or("missing inputSchema")?)?;
    assert_eq!(input_schema["json"]["properties"]["path"]["type"], "string");

    let (status, result) = send(
        &router,
        Method::POST,
        "/api/tools/list-available-workflows/execute",
        Some(json!({"data": {}})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        result["workflows"],
        json!([
            {"id": "code-agent-input-processor"},
            {"id": "code-agent-output-processor"}
        ])
    );
    Ok(())
}

#[tokio::test]
async fn global_tool_execute_rejects_malformed_requests() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;

    let (status, payload) = send(
        &router,
        Method::POST,
        "/api/tools/list-available-workflows/execute",
        Some(json!([])),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(payload["issues"][0]["field"], "root");
    assert_eq!(
        payload["issues"][0]["message"],
        "Invalid input: expected object, received array"
    );

    let (status, payload) = send(
        &router,
        Method::POST,
        "/api/tools/list-available-workflows/execute",
        Some(json!({})),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(payload["issues"][0]["field"], "data");
    assert_eq!(payload["issues"][0]["message"], "data is required");

    let (status, payload) = send(
        &router,
        Method::POST,
        "/api/tools/list-available-workflows/execute",
        Some(json!({"data": false})),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(payload["error"], "Argument \"data\" is required");
    Ok(())
}
