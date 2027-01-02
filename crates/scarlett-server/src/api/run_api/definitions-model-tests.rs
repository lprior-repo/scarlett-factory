use super::*;

fn catalog() -> Arc<super::super::super::models::Catalog> {
    let mut catalog = (*super::super::super::model_catalog::registry_catalog()).clone();
    let provider = catalog.providers.iter_mut().find(|entry| !entry.models.is_empty()).unwrap();
    provider.enabled = true;
    provider.default_model = Some(provider.models[0].id.clone());
    let provider = provider.clone();
    catalog.providers = vec![provider];
    Arc::new(catalog)
}

#[tokio::test]
async fn launch_admits_and_persists_catalog_model_and_repository() {
    let pool = db_pool().await;
    let project_id = Uuid::new_v4();
    let scope = ProjectScope::new("org-1".to_owned(), project_id);
    seed_environment(&pool, &scope, "default", "model-test").await;
    let version = create_version_in(&pool, &scope).await;
    let catalog = catalog();
    let provider = &catalog.providers[0];
    let model = provider.default_model.clone().unwrap();
    let app = router(AppState {
        configuration: Arc::new(PgConfigurationStore::new(pool.clone(), false)),
        model_catalog: Some(catalog.clone()),
        runs: Arc::new(PgRunDefinitions::new(pool.clone())),
        pool: pool.clone(),
        authority: Arc::new(ProjectAuthority { project_id }),
    });
    let mut intent = run_intent(version.id, None);
    intent.target = scarlett_runtime::api_runs::definitions::RunTarget::Git {
        repo: "example/project".to_owned(), branch: "main".to_owned(), tag: None, sha: None,
    };
    let (status, _, bytes) = send(app.clone(), "POST", "/api/v1/runs", Some(serde_json::to_value(&intent).unwrap())).await;
    assert_eq!(status, StatusCode::CREATED);
    let body: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(body["repository"]["name"], "example/project");
    assert_eq!(body["models"][0]["provider"], provider.id);
    assert_eq!(body["models"][0]["name"], model);
    let row: (Value, Value) = sqlx::query_as("SELECT target, models FROM public.scarlett_api_run_definitions WHERE org = $1 AND project_id = $2 AND run_id = $3")
        .bind(scope.org()).bind(scope.project()).bind(body["id"].as_str().unwrap()).fetch_one(&pool).await.unwrap();
    assert_eq!(row.0["repo"], "example/project");
    assert_eq!(row.1, body["models"]);
    intent.args.model = Some("definitely-not-a-catalog-model".to_owned());
    intent.args.provider = Some(provider.id.clone());
    let (status, _, bytes) = send(app, "POST", "/api/v1/runs", Some(serde_json::to_value(intent).unwrap())).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    let body: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(body["errors"][0]["code"], "model_invalid");
}

#[tokio::test]
async fn launch_pins_selected_catalog_model() {
    let pool = db_pool().await;
    let project_id = Uuid::new_v4();
    let scope = ProjectScope::new("org-1".to_owned(), project_id);
    seed_environment(&pool, &scope, "default", "model-test").await;
    let version = create_version_in(&pool, &scope).await;
    let catalog = catalog();
    let provider = &catalog.providers[0];
    let model = &provider.models[0].id;
    let app = router(AppState {
        configuration: Arc::new(PgConfigurationStore::new(pool.clone(), false)),
        model_catalog: Some(catalog.clone()),
        runs: Arc::new(PgRunDefinitions::new(pool.clone())),
        pool,
        authority: Arc::new(ProjectAuthority { project_id }),
    });
    let mut intent = run_intent(version.id, None);
    intent.args.model = Some(model.clone());
    let (status, _, bytes) = send(app, "POST", "/api/v1/runs", Some(serde_json::to_value(intent).unwrap())).await;
    assert_eq!(status, StatusCode::CREATED);
    let body: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(body["models"][0]["provider"], provider.id);
    assert_eq!(body["models"][0]["name"], *model);
}
