use super::*;

#[tokio::test]
async fn run_source_returns_saved_definition_only_within_project() {
    let pool = db_pool().await;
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
}
