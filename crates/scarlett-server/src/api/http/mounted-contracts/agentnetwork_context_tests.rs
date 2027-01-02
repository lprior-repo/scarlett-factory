use super::*;

#[tokio::test]
async fn network_tool_preserves_request_context() -> TestResult {
    let fx = fixture().await?;
    scarlett_runtime::pg::workflow_schema::initialize_public_workflow_schema(&fx.pool).await?;
    seed_network_root(&fx.pool, json!({})).await?;
    sqlx::query(r#"UPDATE scarlett_agent_versions SET tools=$1 WHERE "agentId"=$2"#)
        .bind(json!({"runner":{"id":"run-workflow"}}))
        .bind(STORED_ROOT)
        .execute(&fx.pool).await?;
    let captured = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}/v1", listener.local_addr()?);
    let provider = Router::new()
        .route("/v1/responses", axum::routing::post(route_network_provider))
        .with_state(NetworkProviderState {
            captured,
            output_text: r#"{"primitiveId":"runner","primitiveType":"tool","prompt":"{\"workflowId\":\"network-context-child\",\"inputData\":{}}","selectionReason":"run"}"#,
        });
    let server = tokio::spawn(async move { let _ = axum::serve(listener, provider).await; });
    let router = router_for(&fx).await?.layer(axum::Extension(
        crate::units::agent_generate::ProviderEndpointOverride { base, key: "fixture".into() },
    ));
    let definition = json!({
        "id":"network-context-child", "inputSchema":{"type":"object"},
        "outputSchema":{"type":"object"},
        "requestContextSchema":{"type":"object","required":["region"]},
        "graph":[{"type":"mapping","id":"read-region","mapConfig":json!({
            "region":{"requestContextPath":"region"}
        }).to_string()}]
    });
    let (status, saved) = send(&router, Method::POST, "/api/stored/workflows", Some(definition)).await?;
    assert_eq!(status, StatusCode::OK, "{saved}");
    let (status, _, bytes) = raw(&router, Method::POST, &path(STORED_ROOT), Some(json!({
        "messages":"Run the workflow", "runId":"network-context-run", "maxSteps":1,
        "memory":{"thread":"network-context-thread","resource":"local"},
        "requestContext":{"region":"north"}
    }))).await?;
    server.abort();
    let text = std::str::from_utf8(&bytes)?;
    assert_eq!(status, StatusCode::OK, "{text}");
    let finish = text.lines().filter_map(|line| line.strip_prefix("data: "))
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .find(|event| event["type"] == "finish")
        .ok_or_else(|| format!("missing finish event: {text}"))?;
    assert_eq!(finish["payload"]["steps"][0]["result"]["result"]["region"], "north", "{finish}");
    Ok(())
}
