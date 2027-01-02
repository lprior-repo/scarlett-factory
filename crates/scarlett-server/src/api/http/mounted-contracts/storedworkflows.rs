use super::*;

#[tokio::test]
async fn mounted_stored_workflow_crud_round_trips_and_filters_definitions() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;

    let (status, body) = send(&router, Method::GET, "/api/stored/workflows", None).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, json!({"workflows": [], "total": 0}));

    let invalid_graph_id = "mounted-empty-graph-workflow";
    let (status, invalid_graph) = send(
        &router,
        Method::POST,
        "/api/stored/workflows",
        Some(json!({
            "id": invalid_graph_id,
            "inputSchema": {"type": "object"},
            "outputSchema": {"type": "object"},
            "graph": []
        })),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{invalid_graph}");
    assert_eq!(invalid_graph["error"], "Invalid request body");
    let invalid_graph_exists: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM scarlett_workflow_definitions WHERE id=$1)",
    )
    .bind(invalid_graph_id)
    .fetch_one(&fx.pool)
    .await?;
    assert!(!invalid_graph_exists);

    let invalid_bodies = [
        (
            "mounted-unknown-field-workflow",
            json!({
                "id": "mounted-unknown-field-workflow",
                "inputSchema": {"type": "object"},
                "outputSchema": {"type": "object"},
                "graph": [{"type": "sleep", "id": "pause", "duration": 1}],
                "unexpected": true
            }),
        ),
        (
            "mounted-invalid-type-workflow",
            json!({
                "id": "mounted-invalid-type-workflow",
                "inputSchema": {"type": "object"},
                "outputSchema": {"type": "object"},
                "graph": [{"type": "sleep", "id": "pause", "duration": 1}],
                "metadata": []
            }),
        ),
        (
            "mounted-invalid-author-workflow",
            json!({
                "id": "mounted-invalid-author-workflow",
                "inputSchema": {},
                "outputSchema": {},
                "graph": [{"type": "sleep", "id": "pause", "duration": 1}],
                "authorId": 42
            }),
        ),
    ];
    for (id, invalid) in invalid_bodies {
        let (status, body) = send(
            &router,
            Method::POST,
            "/api/stored/workflows",
            Some(invalid),
        )
        .await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        let exists: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM scarlett_workflow_definitions WHERE id=$1)",
        )
        .bind(id)
        .fetch_one(&fx.pool)
        .await?;
        assert!(!exists);
    }

    let (status, invalid_dependency) = send(
        &router,
        Method::POST,
        "/api/stored/workflows",
        Some(json!({
            "id": "mounted-invalid-bundle",
            "inputSchema": {},
            "outputSchema": {},
            "graph": [{"type": "sleep", "id": "pause", "duration": 1}],
            "dependencies": [{
                "id": "mounted-invalid-helper",
                "inputSchema": {},
                "outputSchema": {},
                "graph": [{"type": "sleep", "id": "pause", "duration": 1}],
                "metadata": []
            }]
        })),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{invalid_dependency}");
    let invalid_bundle_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM scarlett_workflow_definitions WHERE id IN ('mounted-invalid-bundle', 'mounted-invalid-helper')",
    )
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(invalid_bundle_count, 0);

    let original = json!({
        "id": "mounted-crud-workflow",
        "description": "Initial stored workflow",
        "authorId": "alice",
        "inputSchema": {"type": "object", "properties": {"prompt": {"type": "string"}}},
        "outputSchema": {"type": "object", "properties": {"text": {"type": "string"}}},
        "graph": [{"type": "sleep", "id": "pause", "duration": 1}]
    });
    let (status, body) = send(
        &router,
        Method::POST,
        "/api/stored/workflows",
        Some(original),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body, json!({"ok": true, "id": "mounted-crud-workflow"}));

    let (status, detail) = send(
        &router,
        Method::GET,
        "/api/stored/workflows/mounted-crud-workflow",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(detail["id"], "mounted-crud-workflow");
    assert_eq!(detail["description"], "Initial stored workflow");
    assert_eq!(detail["authorId"], "alice");
    assert_eq!(detail["status"], "active");
    assert_eq!(
        detail["inputSchema"]["properties"]["prompt"]["type"],
        "string"
    );
    assert_eq!(
        detail["graph"],
        json!([{"type": "sleep", "id": "pause", "duration": 1}])
    );

    let (status, body) = send(
        &router,
        Method::GET,
        "/api/stored/workflows?status=active",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["total"], 1);
    assert_eq!(body["workflows"][0]["id"], "mounted-crud-workflow");
    assert_eq!(
        body["workflows"][0]["description"],
        "Initial stored workflow"
    );
    let (status, by_author) = send(
        &router,
        Method::GET,
        "/api/stored/workflows?authorId=alice",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(by_author["total"], 1);
    assert_eq!(by_author["workflows"][0]["id"], "mounted-crud-workflow");
    assert_eq!(by_author["workflows"][0]["authorId"], "alice");

    let (status, explicitly_empty) = send(
        &router,
        Method::GET,
        "/api/stored/workflows?authorId=",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(explicitly_empty, json!({"workflows": [], "total": 0}));

    let (status, body) = send(
        &router,
        Method::GET,
        "/api/stored/workflows?status=inactive",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, json!({"workflows": [], "total": 0}));

    let updated = json!({
        "id": "mounted-crud-workflow",
        "description": "Updated stored workflow",
        "metadata": {"revision": 2},
        "inputSchema": {"type": "object", "properties": {"prompt": {"type": "string"}}},
        "outputSchema": {"type": "object", "properties": {"text": {"type": "string"}}},
        "graph": [{"type": "sleep", "id": "pause", "duration": 2}]
    });
    let (status, body) = send(
        &router,
        Method::POST,
        "/api/stored/workflows",
        Some(updated),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, json!({"ok": true, "id": "mounted-crud-workflow"}));
    let (status, invalid_update) = send(
        &router,
        Method::POST,
        "/api/stored/workflows",
        Some(json!({
            "id": "mounted-crud-workflow",
            "description": "must not persist",
            "inputSchema": {"type": "object"},
            "outputSchema": {"type": "object"},
            "graph": [{"type": "sleep", "id": "pause", "duration": 1}],
            "unexpected": true
        })),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{invalid_update}");
    let (status, detail) = send(
        &router,
        Method::GET,
        "/api/stored/workflows/mounted-crud-workflow",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(detail["description"], "Updated stored workflow");
    assert_eq!(detail["metadata"], json!({"revision": 2}));
    assert_eq!(
        detail["graph"],
        json!([{"type": "sleep", "id": "pause", "duration": 2}])
    );
    assert_eq!(detail["authorId"], "alice");

    let (status, body) = send(&router, Method::GET, "/api/stored/workflows", None).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["total"], 1);
    assert_eq!(body["workflows"].as_array().map(Vec::len), Some(1));
    assert_eq!(
        body["workflows"][0]["description"],
        "Updated stored workflow"
    );

    let (status, body) = send(
        &router,
        Method::DELETE,
        "/api/stored/workflows/mounted-crud-workflow",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body,
        json!({"success": true, "message": "Workflow mounted-crud-workflow deleted"})
    );

    let (status, body) = send(
        &router,
        Method::GET,
        "/api/stored/workflows/mounted-crud-workflow",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(
        body["error"],
        "Dynamic workflow \"mounted-crud-workflow\" not found"
    );

    let (status, body) = send(&router, Method::GET, "/api/stored/workflows", None).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, json!({"workflows": [], "total": 0}));
    Ok(())
}

#[tokio::test]
async fn mounted_stored_workflow_missing_detail_and_delete_are_consistent() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;

    let (status, body) = send(
        &router,
        Method::GET,
        "/api/stored/workflows/not-present",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["error"], "Dynamic workflow \"not-present\" not found");

    let (status, body) = send(
        &router,
        Method::DELETE,
        "/api/stored/workflows/not-present",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["error"], "Dynamic workflow \"not-present\" not found");
    Ok(())
}

#[tokio::test]
async fn workflow_bundle_rolls_back_dependencies_when_root_write_fails() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let path = "/api/stored/workflows";
    let (status, initial) = send(&router, Method::GET, path, None).await?;
    assert_eq!(status, StatusCode::OK, "{initial}");
    sqlx::query("ALTER TABLE scarlett_workflow_definitions ADD CONSTRAINT reject_root CHECK (id <> 'rejected-root')")
        .execute(&fx.pool).await?;
    let mut root = json!({
        "id":"rejected-root",
        "inputSchema":{"type":"object"},
        "outputSchema":{"type":"object"},
        "graph":[{"type":"sleep","id":"pause","duration":1}]
    });
    let mut dependency = root.clone();
    dependency["id"] = json!("accepted-dependency");
    root["dependencies"] = json!([dependency]);
    let (status, error) = send(&router, Method::POST, path, Some(root)).await?;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{error}");
    let (status, after) = send(&router, Method::GET, path, None).await?;
    assert_eq!(status, StatusCode::OK, "{after}");
    assert_eq!(after, json!({"workflows":[],"total":0}));
    Ok(())
}

const SAVE_WORKFLOW_EXECUTE: &str = "/api/agents/workflow-builder/tools/save-workflow/execute";

#[tokio::test]
async fn save_workflow_persists_and_reads_back_definition() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let id = "tool-save-workflow";
    let definition = json!({
        "id": id,
        "description": "Saved through the workflow-builder tool",
        "inputSchema": {"type": "object", "properties": {"prompt": {"type": "string"}}},
        "outputSchema": {"type": "object", "properties": {"text": {"type": "string"}}},
        "graph": [{"type": "sleep", "id": "wait", "duration": 1}]
    });
    let (status, body) = super::agentworkflowmanagement::execute_approved_workflow_tool(
        &router, SAVE_WORKFLOW_EXECUTE, "save-workflow-contract", json!({"data": definition}),
    ).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body, json!({"ok": true, "id": id}));
    let reloaded = router_for(&fx).await?;
    let (status, stored) = send(
        &reloaded,
        Method::GET,
        &format!("/api/stored/workflows/{id}"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{stored}");
    for key in ["id", "description", "inputSchema", "outputSchema", "graph"] {
        assert_eq!(stored[key], definition[key], "{key}");
    }
    Ok(())
}

#[tokio::test]
async fn stored_workflows_are_isolated_by_org_and_project() -> TestResult {
    let fx = fixture().await?;
    let second_project = "11111111-1111-4111-8111-111111111111";
    seed_mcp_project(&fx, "local", second_project).await?;
    let first = integration_router(&fx, &[]);
    let second = integration_router(&fx, &[]).layer(axum::middleware::map_request(
        move |mut request: Request<Body>| async move {
            request.headers_mut().insert(
                "x-scarlett-project",
                header::HeaderValue::from_static(second_project),
            );
            request
        },
    ));
    let id = "scope-isolated-workflow";
    let definition = |description: &str| {
        json!({
            "id": id,
            "description": description,
            "inputSchema": {"type": "object"},
            "outputSchema": {"type": "object"},
            "graph": [{"type": "sleep", "id": "pause", "duration": 1}]
        })
    };

    let (status, saved) = send(
        &first,
        Method::POST,
        "/api/stored/workflows",
        Some(definition("first project")),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{saved}");

    let (status, missing) = send(
        &second,
        Method::GET,
        &format!("/api/stored/workflows/{id}"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{missing}");
    let (status, listing) = send(&second, Method::GET, "/api/stored/workflows", None).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(listing, json!({"workflows": [], "total": 0}));

    let (status, saved) = send(
        &second,
        Method::POST,
        "/api/stored/workflows",
        Some(definition("second project")),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{saved}");
    for (router, expected) in [(&first, "first project"), (&second, "second project")] {
        let (status, detail) = send(
            router,
            Method::GET,
            &format!("/api/stored/workflows/{id}"),
            None,
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{detail}");
        assert_eq!(detail["description"], expected);
        assert!(detail.get("org_id").is_none() && detail.get("project_id").is_none());
    }

    sqlx::query(
        r#"INSERT INTO scarlett_workflow_definitions
            (id, description, "inputSchema", "outputSchema", graph, status, source, "createdAt", "updatedAt")
           VALUES ('unscoped-legacy-workflow', 'legacy', '{}', '{}', '[]', 'active', 'test', now(), now())"#,
    )
    .execute(&fx.pool)
    .await?;
    for router in [&first, &second] {
        let (status, missing) = send(
            router,
            Method::GET,
            "/api/stored/workflows/unscoped-legacy-workflow",
            None,
        )
        .await?;
        assert_eq!(status, StatusCode::NOT_FOUND, "{missing}");
        let (status, listing) = send(router, Method::GET, "/api/stored/workflows", None).await?;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(listing["total"], 1);
    }

    let (status, deleted) = send(
        &second,
        Method::DELETE,
        &format!("/api/stored/workflows/{id}"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{deleted}");
    let (status, kept) = send(
        &first,
        Method::GET,
        &format!("/api/stored/workflows/{id}"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{kept}");
    let (status, missing) = send(
        &second,
        Method::GET,
        &format!("/api/stored/workflows/{id}"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{missing}");
    Ok(())
}

#[tokio::test]
async fn save_workflow_rejects_invalid_definition_without_persisting() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let id = "tool-save-invalid";
    let (status, body) = send(&router,Method::POST,SAVE_WORKFLOW_EXECUTE,
        Some(json!({"data": {"id": id, "inputSchema": {"type": "object"}, "outputSchema": {"type": "object"}, "graph": []}})),
    ).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["error"], "Invalid tool arguments");
    assert!(body["issues"].as_array().is_some_and(|issues| issues.iter().any(|issue|
        issue.as_str().is_some_and(|message| message.starts_with("data.graph:")))), "{body}");
    let (status, missing) = send(
        &router,
        Method::GET,
        &format!("/api/stored/workflows/{id}"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{missing}");
    Ok(())
}
