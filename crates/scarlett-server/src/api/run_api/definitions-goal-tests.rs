use super::*;

#[tokio::test]
async fn settings_goal_overrides_workflow_and_file_goal_is_frozen() -> TestResult {
    let (_db, pool) = db_pool().await?;
    let (app, scope) = isolated_app(pool.clone());
    seed_environment(&pool, &scope, "default", "marker").await;
    let workflow = WorkflowVersion {
        entrypoint: "workflow.yaml".to_owned(),
        files: BTreeMap::from([
            ("workflow.yaml".to_owned(), format!("goal: admitted goal\n{}", valid_yaml())),
            ("goal.txt".to_owned(), "goal from frozen file".to_owned()),
        ]),
        workflow_dependencies: BTreeMap::new(),
    };
    let stored = versions::create(&pool, &scope, &workflow).await.unwrap();
    let native_scope = scarlett_runtime::api_runs::Scope::new(scope.org(), scope.project().to_owned()).unwrap();
    for (settings, expected) in [
        (serde_json::json!({"goal": "settings goal"}), "settings goal"),
        (serde_json::json!({"goal_file": "goal.txt"}), "goal from frozen file"),
        (serde_json::json!({}), "admitted goal"),
    ] {
        let mut request = serde_json::to_value(run_intent(stored.id, None)).unwrap();
        request["args"] = settings;
        let (status, _, body) = send(app.clone(), "POST", "/api/v1/runs", Some(request)).await;
        assert_eq!(status, StatusCode::CREATED, "{}", String::from_utf8_lossy(&body));
        let response: Value = serde_json::from_slice(&body).unwrap();
        let id = Ulid::from_str(response["id"].as_str().unwrap()).unwrap();
        let native = scarlett_runtime::api_runs::get(
            &pool, &native_scope, scarlett_runtime::api_runs::ulid_to_uuid(id.0),
        ).await.unwrap();
        assert_eq!(native.context.ok_or("missing native run context")?["goal"], expected);
    }
    Ok(())
}
