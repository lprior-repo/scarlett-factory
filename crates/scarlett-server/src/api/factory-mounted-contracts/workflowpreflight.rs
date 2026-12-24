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
fn nested(id: &str, target: &str) -> Value {
    definition(
        id,
        json!([{"type":"workflow","id":"nested","workflowId":target}]),
    )
}
#[tokio::test]
async fn nested_workflows_validate_before_changes_are_visible() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let path = "/api/stored/workflows";
    let mut root = nested("parent", "child");
    let (status, missing) = send(&router, Method::POST, path, Some(root.clone())).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{missing}");
    assert!(
        missing["error"]
            .as_str()
            .is_some_and(|message| message.contains("missing-reference")),
        "{missing}"
    );
    root["dependencies"] = json!([nested("child", "parent")]);
    let (status, cycle) = send(&router, Method::POST, path, Some(root.clone())).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{cycle}");
    assert!(
        cycle["error"]
            .as_str()
            .is_some_and(|message| message.contains("circular")),
        "{cycle}"
    );
    let (_, after) = send(&router, Method::GET, path, None).await?;
    assert_eq!(after["total"], 0);
    root["dependencies"] = json!([definition(
        "child",
        json!([{"type":"sleep","id":"pause","duration":2}])
    )]);
    let (status, ok) = send(&router, Method::POST, path, Some(root)).await?;
    assert_eq!(status, StatusCode::OK, "{ok}");
    assert_eq!(ok["dependencyIds"], json!(["child"]));
    let (status, ok) = send(&router, Method::POST, path, Some(nested("other", "child"))).await?;
    assert_eq!(status, StatusCode::OK, "{ok}");

    let b = definition(
        "cycle-b",
        json!([{"type":"sleep","id":"pause","duration":2}]),
    );
    let (status, saved_b) = send(&router, Method::POST, path, Some(b.clone())).await?;
    assert_eq!(status, StatusCode::OK, "{saved_b}");
    let (status, saved_a) = send(
        &router,
        Method::POST,
        path,
        Some(nested("cycle-a", "cycle-b")),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{saved_a}");
    let (status, cycle) = send(
        &router,
        Method::POST,
        path,
        Some(nested("cycle-b", "cycle-a")),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{cycle}");
    assert!(
        cycle["error"]
            .as_str()
            .is_some_and(|message| message.contains("circular")),
        "{cycle}"
    );
    let (status, unchanged_b) =
        send(&router, Method::GET, &format!("{path}/cycle-b"), None).await?;
    assert_eq!(status, StatusCode::OK, "{unchanged_b}");
    assert_eq!(unchanged_b["graph"], b["graph"]);

    let (_, after) = send(&router, Method::GET, path, None).await?;
    assert_eq!(after["total"], 5);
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
    let (status, saved) = send(&router, Method::POST, path, Some(json!({"data":workflow}))).await?;
    assert_eq!(status, StatusCode::OK, "{saved}");
    workflow["graph"][0]["mapConfig"] =
        json!(json!({"name":{"step":"never-ran","path":"title"}}).to_string());
    let (status, err) = send(&router, Method::POST, path, Some(json!({"data":workflow}))).await?;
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
    assert!(body["error"].as_str().is_some_and(|error| error.contains("classifierId") && error.contains("not-registered")), "{body}");
    let rows: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM scarlett_workflow_definitions WHERE id=$1")
            .bind(id)
            .fetch_one(&fx.pool)
            .await?;
    assert_eq!(rows, 0);
    Ok(())
}
