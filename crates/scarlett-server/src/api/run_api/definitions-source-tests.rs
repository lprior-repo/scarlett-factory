use super::*;

#[tokio::test]
async fn corrupt_stored_graph_reports_server_error() -> TestResult {
    let (_db, pool) = db_pool().await?;
    let (app, scope) = isolated_app(pool.clone());
    seed_environment(&pool, &scope, "default", "graph-corruption-test").await;
    let source = valid_yaml().replace("name: example", &format!("name: graph-{}", uuid::Uuid::new_v4()));
    let version = versions::create(&pool, &scope, &WorkflowVersion {
        entrypoint: "workflow.yaml".to_owned(),
        files: BTreeMap::from([("workflow.yaml".to_owned(), source)]),
        workflow_dependencies: BTreeMap::new(),
    }).await.map_err(|error| format!("{error:?}"))?;
    let (status, _, bytes) = send(app.clone(), "POST", "/api/v1/runs", Some(serde_json::to_value(run_intent(version.id, None)).unwrap())).await;
    assert_eq!(status, StatusCode::CREATED);
    let created: Value = serde_json::from_slice(&bytes).unwrap();
    let id = created["id"].as_str().unwrap();
    sqlx::query("UPDATE public.scarlett_api_blobs SET content=$1,size=octet_length($1::bytea) WHERE hash=$2")
        .bind(b"not a saved bundle".as_slice())
        .bind(version.id.to_string())
        .execute(&pool).await.unwrap();
    let (status, _, _) = send(app, "GET", &format!("/api/v1/runs/{id}/graph"), None).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    Ok(())
}

#[tokio::test]
async fn run_source_returns_saved_definition_only_within_project() -> TestResult {
    let (_db, pool) = db_pool().await?;
    let (app, scope) = isolated_app(pool.clone());
    seed_environment(&pool, &scope, "default", "source-test").await;
    let version = create_version_in(&pool, &scope).await;
    let (status, _, bytes) = send(
        app.clone(),
        "POST",
        "/api/v1/runs",
        Some(serde_json::to_value(run_intent(version.id, None)).unwrap()),
    ).await;
    assert_eq!(status, StatusCode::CREATED);
    let created: Value = serde_json::from_slice(&bytes).unwrap();
    let id = created["id"].as_str().unwrap();
    let path = format!("/api/v1/runs/{id}/source");
    let (status, _, bytes) = send(app, "GET", &path, None).await;
    assert_eq!(status, StatusCode::OK);
    let body: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(body["source"], valid_yaml());
    let (other, _) = isolated_app(pool);
    let (status, _, _) = send(other, "GET", &path, None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    Ok(())
}
