use super::*;

#[tokio::test]
async fn workflow_reads_return_the_saved_definition_and_its_runs_with_project_isolation() -> TestResult {
    let (_db, pool) = db_pool().await?;
    let (app, scope) = isolated_app(pool.clone());
    seed_environment(&pool, &scope, "default", "workflow-read-test").await;
    let stored = create_version_in(&pool, &scope).await;
    let (status, _, bytes) = send(
        app.clone(),
        "POST",
        "/api/v1/runs",
        Some(serde_json::to_value(run_intent(stored.id, None))?),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{}", String::from_utf8_lossy(&bytes));
    let created: Value = serde_json::from_slice(&bytes)?;
    assert_eq!(created["workflow"]["slug"], "example");
    let (status, _, bytes) = send(app.clone(), "GET", "/api/v1/workflows", None).await;
    assert_eq!(status, StatusCode::OK);
    let listed: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(listed["data"].as_array().unwrap().len(), 1);
    assert_eq!(listed["data"][0]["name"], "example");
    assert_eq!(listed["data"][0]["slug"], "example");
    assert_eq!(listed["data"][0]["filename"], "workflow.yaml");
    assert_eq!(listed["data"][0]["workflow_version_id"], stored.id.to_string());
    assert_eq!(listed["pagination"]["has_more"], false);
    let (status, _, bytes) = send(
        app.clone(), "GET", "/api/v1/workflows?page[limit]=1&page[offset]=1", None,
    ).await;
    assert_eq!(status, StatusCode::OK);
    let page: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(page["data"], json!([]));
    let (status, _, bytes) = send(app.clone(), "GET", "/api/v1/workflows/example", None).await;
    assert_eq!(status, StatusCode::OK);
    let detail: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(detail["name"], "example");
    assert_eq!(detail["slug"], "example");
    assert_eq!(detail["filename"], "workflow.yaml");
    assert_eq!(detail["workflow_version_id"], stored.id.to_string());
    assert!(detail["graph"].as_str().is_some_and(|graph| !graph.is_empty()));
    let (status, _, bytes) = send(app.clone(), "GET", "/api/v1/workflows/example/runs", None).await;
    assert_eq!(status, StatusCode::OK);
    let runs: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(runs["data"].as_array().unwrap().len(), 1);
    assert_eq!(runs["data"][0]["id"], created["id"]);
    assert_eq!(runs["data"][0]["workflow"]["slug"], "example");
    assert_eq!(runs["meta"]["has_more"], false);
    let (status, _, bytes) = send(
        app, "GET", "/api/v1/workflows/example/runs?page[limit]=1&page[offset]=1", None,
    ).await;
    assert_eq!(status, StatusCode::OK);
    let page: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(page["data"], json!([]));
    let (foreign, _) = isolated_app(pool);
    let (status, _, bytes) = send(foreign.clone(), "GET", "/api/v1/workflows", None).await;
    assert_eq!(status, StatusCode::OK);
    let listed: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(listed["data"], json!([]));
    for path in ["/api/v1/workflows/example", "/api/v1/workflows/example/runs"] {
        let (status, _, _) = send(foreign.clone(), "GET", path, None).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }
    Ok(())
}
