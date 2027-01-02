use super::*;

async fn model_app(pool: &PgPool) -> (Router, ProjectScope, WorkflowVersionId) {
    let project_id = Uuid::new_v4();
    let scope = ProjectScope::new("org-1", project_id);
    seed_environment(pool, &scope, "default", "model-test").await;
    let version = create_version_in(pool, &scope).await;
    let mut state = production_state(pool.clone());
    state.authority = Arc::new(ProjectAuthority { project_id });
    (router(state), scope, version.id)
}

async fn launch(app: Router, intent: &RunIntent, expected: StatusCode) -> Value {
    let (status, _, bytes) = send(
        app,
        "POST",
        "/api/v1/runs",
        Some(serde_json::to_value(intent).unwrap()),
    )
    .await;
    assert_eq!(status, expected, "{}", String::from_utf8_lossy(&bytes));
    serde_json::from_slice(&bytes).unwrap()
}

async fn reload(pool: &PgPool, scope: &ProjectScope, body: &Value) -> definitions::StoredDefinition {
    let id: Ulid = serde_json::from_value(body["id"].clone()).unwrap();
    definitions::get(pool, scope, id).await.unwrap()
}

#[tokio::test]
async fn launch_admits_and_persists_catalog_model_and_repository() -> TestResult {
    let (_db, pool) = db_pool().await?;
    let (app, scope, version) = model_app(&pool).await;
    let mut intent = run_intent(version, None);
    intent.target = definitions::RunTarget::Git {
        repo: "example/project".to_owned(),
        branch: "main".to_owned(),
        tag: None,
        sha: None,
    };
    let body = launch(app, &intent, StatusCode::CREATED).await;
    let expected = json!([{ "provider": "302ai", "name": "MiniMax-M1" }]);
    assert_eq!(body["repository"]["name"], "example/project");
    assert_eq!(body["models"], expected);
    let stored = reload(&pool, &scope, &body).await;
    assert_eq!(stored.target, intent.target);
    assert_eq!(json!(stored.models), expected);
    Ok(())
}

#[tokio::test]
async fn launch_rejects_unknown_catalog_model() -> TestResult {
    let (_db, pool) = db_pool().await?;
    let (app, _, version) = model_app(&pool).await;
    let mut intent = run_intent(version, None);
    intent.args.model = Some("definitely-not-a-catalog-model".to_owned());
    intent.args.provider = Some("openai".to_owned());
    let body = launch(app, &intent, StatusCode::UNPROCESSABLE_ENTITY).await;
    assert_eq!(body["errors"][0]["code"], "model_invalid");
    Ok(())
}

#[tokio::test]
async fn launch_pins_selected_catalog_model() -> TestResult {
    let (_db, pool) = db_pool().await?;
    let (app, scope, version) = model_app(&pool).await;
    let mut intent = run_intent(version, None);
    intent.args.provider = Some("openai".to_owned());
    intent.args.model = Some("gpt-4o-mini".to_owned());
    let body = launch(app, &intent, StatusCode::CREATED).await;
    let expected = json!([{ "provider": "openai", "name": "gpt-4o-mini" }]);
    assert_eq!(body["models"], expected);
    assert_eq!(json!(reload(&pool, &scope, &body).await.models), expected);
    Ok(())
}

#[tokio::test]
async fn launch_accepts_a_slash_model_on_its_explicit_provider() -> TestResult {
    let (_db, pool) = db_pool().await?;
    let (app, scope, version) = model_app(&pool).await;
    let mut intent = run_intent(version, None);
    intent.args.provider = Some("therouter".to_owned());
    intent.args.model = Some("openai/gpt-4o-mini".to_owned());
    let body = launch(app, &intent, StatusCode::CREATED).await;
    let expected = json!([{ "provider": "therouter", "name": "openai/gpt-4o-mini" }]);
    assert_eq!(body["models"], expected);
    assert_eq!(json!(reload(&pool, &scope, &body).await.models), expected);
    Ok(())
}

#[tokio::test]
async fn launch_rejects_a_qualified_model_from_a_different_provider() -> TestResult {
    let (_db, pool) = db_pool().await?;
    let (app, _, version) = model_app(&pool).await;
    let mut intent = run_intent(version, None);
    intent.args.provider = Some("therouter".to_owned());
    intent.args.model = Some("openai/gpt-4.1".to_owned());
    let body = launch(app, &intent, StatusCode::UNPROCESSABLE_ENTITY).await;
    assert_eq!(body["errors"][0]["code"], "model_invalid");
    assert_eq!(body["errors"][0]["detail"], "model provider conflicts with model selector");
    Ok(())
}

#[tokio::test]
async fn workflow_run_list_returns_the_persisted_model() -> TestResult {
    let (_db, pool) = db_pool().await?;
    let (app, _, version) = model_app(&pool).await;
    let mut intent = run_intent(version, None);
    intent.args.provider = Some("openai".to_owned());
    intent.args.model = Some("gpt-4.1".to_owned());
    let created = launch(app.clone(), &intent, StatusCode::CREATED).await;
    let (status, _, bytes) = send(app, "GET", "/api/v1/workflows/example/runs", None).await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&bytes));
    let listed: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(listed["data"].as_array().unwrap().len(), 1);
    assert_eq!(listed["data"][0]["id"], created["id"]);
    assert_eq!(listed["data"][0]["models"], json!([{ "provider": "openai", "name": "gpt-4.1" }]));
    Ok(())
}
