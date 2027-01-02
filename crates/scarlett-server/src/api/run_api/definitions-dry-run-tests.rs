use super::*;

#[tokio::test]
async fn dry_run_rejects_explicit_nonlocal_environment() -> TestResult {
    let (_db, pool) = db_pool().await?;
    let project_id = Uuid::new_v4();
    let scope = ProjectScope::new("org-1".to_owned(), project_id);
    seed_environment(&pool, &scope, "remote", "remote-test").await;
    let app = router(AppState {
        configuration: Arc::new(PgConfigurationStore::new(pool.clone(), true)),
        model_catalog: None,
        runs: Arc::new(PgRunDefinitions::new(pool.clone())),
        pool: pool.clone(),
        authority: Arc::new(ProjectAuthority { project_id }),
    });
    let version = create_version_in(&pool, &scope).await;
    let mut intent = run_intent(version.id, Some("remote"));
    intent.args.dry_run = Some(true);
    let (status, _, bytes) = send(app, "POST", "/api/v1/runs", Some(serde_json::to_value(intent).unwrap())).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let body: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(body["errors"][0]["code"], "dry_run_environment_invalid");
    Ok(())
}

#[tokio::test]
async fn dry_run_records_resolvable_local_settings() -> TestResult {
    let (_db, pool) = db_pool().await?;
    let project_id = Uuid::new_v4();
    let scope = ProjectScope::new("org-1".to_owned(), project_id);
    let app = router(AppState {
        configuration: Arc::new(PgConfigurationStore::new(pool.clone(), true)),
        model_catalog: None,
        runs: Arc::new(PgRunDefinitions::new(pool.clone())),
        pool: pool.clone(),
        authority: Arc::new(ProjectAuthority { project_id }),
    });
    let version = create_version_in(&pool, &scope).await;
    let mut intent = run_intent(version.id, None);
    intent.args.dry_run = Some(true);
    let (status, _, bytes) = send(
        app,
        "POST",
        "/api/v1/runs",
        Some(serde_json::to_value(intent).unwrap()),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let body: Value = serde_json::from_slice(&bytes).unwrap();
    let id = Ulid::from_str(body["id"].as_str().unwrap()).unwrap();
    let run_id = scarlett_runtime::api_runs::ulid_to_uuid(id.0);
    let run_scope =
        scarlett_runtime::api_runs::Scope::new(scope.org(), scope.project().to_owned()).unwrap();
    let settings =
        scarlett_runtime::api_runs::run_settings::resolve_scoped(&pool, &run_scope, run_id)
            .await
            .unwrap();
    assert!(settings.dry_run);
    assert!(settings.referenced);
    assert_eq!(settings.environment["id"], "local");
    assert_eq!(settings.environment["provider"], "local");
    assert!(settings.allow_local().unwrap());

    let child = Uuid::new_v4();
    let grandchild = Uuid::new_v4();
    for (id, parent) in [(child, run_id), (grandchild, child)] {
        sqlx::query("INSERT INTO flow.run (run_id, shard, project_id, start_key, graph_digest, engine_version, parent_run) SELECT $1, shard, project_id, $1::text, graph_digest, engine_version, $2 FROM flow.run WHERE run_id = $2")
            .bind(id).bind(parent).execute(&pool).await.unwrap();
        let nested = scarlett_runtime::api_runs::run_settings::resolve_scoped(&pool, &run_scope, id).await.unwrap();
        assert!(nested.dry_run);
        assert_eq!(nested.environment["provider"], "local");
        assert!(nested.allow_local().unwrap());
    }
    let graphs: Vec<(Vec<u8>, Vec<u8>)> = sqlx::query_as("SELECT r.graph_digest, g.body FROM flow.run r JOIN flow.graph g ON g.digest = r.graph_digest WHERE r.run_id = ANY($1) ORDER BY r.run_id")
        .bind(vec![run_id, child, grandchild]).fetch_all(&pool).await.unwrap();
    assert_eq!(graphs.len(), 3);
    assert!(graphs.windows(2).all(|pair| pair[0] == pair[1]));
    let valid: i64 = sqlx::query_scalar("SELECT count(*) FROM flow.run r JOIN flow.graph g ON g.digest = r.graph_digest WHERE r.run_id = ANY($1) AND sha256(g.body) = r.graph_digest")
        .bind(vec![run_id, child, grandchild]).fetch_one(&pool).await.unwrap();
    assert_eq!(valid, 3);
    Ok(())
}
