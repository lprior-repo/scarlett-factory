use super::*;

#[tokio::test]
async fn stored_workflow_preflight_rejects_unsupported_schema_before_insert() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let id = "mounted-workflow-preflight-invalid-schema";
    let (status, body) = send(
        &router,
        Method::POST,
        "/api/stored/workflows",
        Some(json!({
            "id": id,
            "inputSchema": {"type": "object", "properties": {"item": {"$ref": "#/definitions/Item"}}},
            "outputSchema": {"type": "object"},
            "graph": [{"type": "sleep", "id": "pause", "duration": 1}]
        })),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(
        body["error"]
            .as_str()
            .is_some_and(|error| error.contains("$ref")),
        "{body}"
    );
    let rows: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM scarlett_workflow_definitions WHERE id=$1")
            .bind(id)
            .fetch_one(&fx.pool)
            .await?;
    assert_eq!(rows, 0);
    Ok(())
}

#[tokio::test]
async fn stored_workflow_delete_of_missing_definition_returns_not_found() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let (status, body) = send(
        &router,
        Method::DELETE,
        "/api/stored/workflows/no-such-workflow-delete",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    Ok(())
}

#[tokio::test]
async fn stored_workflow_invalid_graph_structure_returns_bad_request() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let id = "mounted-workflow-invalid-sleep-duration";
    let (status, body) = send(
        &router,
        Method::POST,
        "/api/stored/workflows",
        Some(json!({
            "id": id,
            "inputSchema": {"type": "object"},
            "outputSchema": {"type": "object"},
            "graph": [{"type": "sleep", "id": "pause"}]
        })),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    let rows: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM scarlett_workflow_definitions WHERE id=$1")
            .bind(id)
            .fetch_one(&fx.pool)
            .await?;
    assert_eq!(rows, 0);
    Ok(())
}

fn definition(id: &str, graph: Value) -> Value {
    json!({"id":id,"inputSchema":{"type":"object"},"outputSchema":{"type":"object"},"graph":graph})
}

#[tokio::test]
async fn bundles_reject_malformed_calls_and_reserved_ids_before_saving_any_definition() -> TestResult
{
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let path = "/api/stored/workflows";
    let graph = json!([{"type":"sleep","id":"pause","duration":2}]);
    let mut bundle = definition("parent", graph.clone());
    for forbidden in [
        definition(
            "other",
            json!([{"type":"workflow","id":"call"}]),
        ),
        definition("code-agent-output-processor", graph.clone()),
        definition("workflow-builder", graph.clone()),
        definition("parent", graph.clone()),
    ] {
        bundle["dependencies"] = json!([definition("child", graph.clone()), forbidden]);
        let (status, reply) = send(&router, Method::POST, path, Some(bundle.clone())).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{reply}");
        let (_, after) = send(&router, Method::GET, path, None).await?;
        assert_eq!(after["total"], 0);
    }
    bundle["dependencies"] = json!([definition("child", graph)]);
    let (status, reply) = send(&router, Method::POST, path, Some(bundle)).await?;
    assert_eq!(status, StatusCode::OK, "{reply}");
    assert_eq!(reply["dependencyIds"], json!(["child"]));
    let (_, after) = send(&router, Method::GET, path, None).await?;
    assert_eq!(after["total"], 2);
    Ok(())
}
#[tokio::test]
async fn builder_rejects_unresolved_mapping_without_overwriting_a_valid_graph() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let path = "/api/agents/workflow-builder/tools/save-workflow/execute";
    let mut workflow = definition(
        "mapped",
        json!([{"type":"mapping","id":"format","mapConfig":json!({"name":{"value":"stored"}}).to_string()}]),
    );
    let (status, saved) = super::agentworkflowmanagement::execute_approved_workflow_tool(
        &router, path, "save-valid-mapping", json!({"data":workflow}),
    ).await?;
    assert_eq!(status, StatusCode::OK, "{saved}");
    workflow["graph"][0]["mapConfig"] =
        json!(json!({"name":{"step":"never-ran","path":"title"}}).to_string());
    let (status, err) = super::agentworkflowmanagement::execute_approved_workflow_tool(
        &router, path, "reject-unresolved-mapping", json!({"data":workflow}),
    ).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{err}");
    let (status, kept) = send(&router, Method::GET, "/api/stored/workflows/mapped", None).await?;
    assert_eq!(status, StatusCode::OK, "{kept}");
    assert_eq!(
        kept["graph"][0]["mapConfig"],
        json!({"name":{"value":"stored"}}).to_string()
    );
    Ok(())
}

#[tokio::test]
async fn stored_workflow_preflight_rejects_unregistered_classifier_before_insert() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let id = "mounted-workflow-preflight-missing-classifier";
    let (status, body) = send(
        &router,
        Method::POST,
        "/api/stored/workflows",
        Some(json!({
            "id": id,
            "inputSchema": {"type": "object"},
            "outputSchema": {"type": "object"},
            "graph": [{"type": "classifier", "id": "route", "classifierId": "not-registered"}]
        })),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(
        body["error"]
            .as_str()
            .is_some_and(|error| error.contains("classifier")),
        "{body}"
    );
    let rows: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM scarlett_workflow_definitions WHERE id=$1")
            .bind(id)
            .fetch_one(&fx.pool)
            .await?;
    assert_eq!(rows, 0);
    Ok(())
}
