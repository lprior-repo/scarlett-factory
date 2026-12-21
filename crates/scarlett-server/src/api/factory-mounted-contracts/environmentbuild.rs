use super::*;

const PROJECT: &str = "a1000000-0000-4000-8000-000000000001";
const MISSING_PROJECT: &str = "a1000000-0000-4000-8000-000000000002";
const FOREIGN_PROJECT: &str = "a1000000-0000-4000-8000-000000000007";
const BASE: &str = "/web/factory/projects";

async fn seed_project(
    pool: &sqlx::PgPool,
    id: &str,
    org_id: &str,
    working_directory: Option<&str>,
    setup_command: Option<&str>,
    last_build_id: Option<&str>,
    last_build_inputs: Option<&str>,
) -> TestResult {
    sqlx::query(
        "INSERT INTO factory_projects (id, org_id, created_by, name, sandbox_working_directory, workspace_setup_command, last_build_id, last_build_inputs, created_at, updated_at) VALUES ($1::uuid, $2, 'environment-contract', 'Environment contract', $3, $4, $5, $6, '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')",
    )
    .bind(id)
    .bind(org_id)
    .bind(working_directory)
    .bind(setup_command)
    .bind(last_build_id)
    .bind(last_build_inputs)
    .execute(pool)
    .await?;
    Ok(())
}

#[tokio::test]
async fn environment_read_and_patch_persist_only_valid_local_configuration() -> TestResult {
    let fx = fixture().await?;
    seed_project(
        &fx.pool,
        PROJECT,
        "local",
        Some("/workspace/legacy"),
        Some("make setup"),
        None,
        None,
    )
    .await?;
    let router = router_for(&fx).await?;
    let path = format!("{BASE}/{PROJECT}/environment");

    let (status, body) = send(&router, Method::GET, &path, None).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["environment"]["sandbox"]["provider"], "local");
    assert_eq!(
        body["environment"]["sandbox"]["capabilities"]["builds"]["available"],
        false
    );
    assert_eq!(
        body["environment"]["sandbox"]["capabilities"]["builds"]["history"],
        false
    );
    assert_eq!(
        body["environment"]["sandboxWorkingDirectory"],
        "/workspace/legacy"
    );
    assert_eq!(body["environment"]["workspaceSetupCommand"], "make setup");
    sqlx::query(
        "UPDATE factory_projects SET updated_at = date_trunc('milliseconds', clock_timestamp()) WHERE id = $1::uuid AND org_id = 'local'",
    )
    .bind(PROJECT)
    .execute(&fx.pool)
    .await?;
    let baseline_at: String = sqlx::query_scalar(
        "SELECT updated_at::text FROM factory_projects WHERE id = $1::uuid AND org_id = 'local'",
    )
    .bind(PROJECT)
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(
        body["environment"]["repositories"].as_array().map(Vec::len),
        Some(0)
    );

    let (status, body) = send(
        &router,
        Method::PATCH,
        &path,
        Some(json!({
            "sandboxWorkingDirectory": "/workspace/updated",
            "workspaceSetupCommand": "make test"
        })),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["environment"]["sandboxWorkingDirectory"], "/workspace/updated");
    assert_eq!(body["environment"]["workspaceSetupCommand"], "make test");
    let changed_at: String = sqlx::query_scalar(
        "SELECT updated_at::text FROM factory_projects WHERE id = $1::uuid AND org_id = 'local'",
    )
    .bind(PROJECT)
    .fetch_one(&fx.pool)
    .await?;
    let advanced: bool = sqlx::query_scalar(
        "SELECT $2::timestamptz > $1::timestamptz",
    )
    .bind(&baseline_at)
    .bind(&changed_at)
    .fetch_one(&fx.pool)
    .await?;
    assert!(advanced);
    sqlx::query(
        "UPDATE factory_projects SET updated_at = '2000-01-01T00:00:00Z' WHERE id = $1::uuid AND org_id = 'local'",
    )
    .bind(PROJECT)
    .execute(&fx.pool)
    .await?;
    let sentinel_at: String = sqlx::query_scalar(
        "SELECT updated_at::text FROM factory_projects WHERE id = $1::uuid AND org_id = 'local'",
    )
    .bind(PROJECT)
    .fetch_one(&fx.pool)
    .await?;

    for stored_settings in [Some(json!({})), None] {
        sqlx::query(
            "UPDATE factory_projects SET sandbox_settings = $2::jsonb WHERE id = $1::uuid AND org_id = 'local'",
        )
        .bind(PROJECT)
        .bind(stored_settings.clone())
        .execute(&fx.pool)
        .await?;
        let (status, body) = send(
            &router,
            Method::PATCH,
            &path,
            Some(json!({"settings":{}})),
        )
        .await?;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["environment"]["settings"], json!({}));
        let persisted_settings: Option<serde_json::Value> = sqlx::query_scalar(
            "SELECT sandbox_settings FROM factory_projects WHERE id = $1::uuid AND org_id = 'local'",
        )
        .bind(PROJECT)
        .fetch_one(&fx.pool)
        .await?;
        assert_eq!(persisted_settings, stored_settings);
        let settings_timestamp: String = sqlx::query_scalar(
            "SELECT updated_at::text FROM factory_projects WHERE id = $1::uuid AND org_id = 'local'",
        )
        .bind(PROJECT)
        .fetch_one(&fx.pool)
        .await?;
        assert_eq!(settings_timestamp, sentinel_at);
    }

    let (status, body) = send(
        &router,
        Method::PATCH,
        &path,
        Some(json!({
            "sandboxWorkingDirectory": "/workspace/updated",
            "workspaceSetupCommand": "make test"
        })),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["environment"]["sandboxWorkingDirectory"], "/workspace/updated");
    assert_eq!(body["environment"]["workspaceSetupCommand"], "make test");
    let repeated_at: String = sqlx::query_scalar(
        "SELECT updated_at::text FROM factory_projects WHERE id = $1::uuid AND org_id = 'local'",
    )
    .bind(PROJECT)
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(repeated_at, sentinel_at);

    let (status, body) = send(
        &router,
        Method::PATCH,
        &path,
        Some(json!({"buildTriggers":{"push":{"enabled":true}}})),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"], "no_builds");

    let (status, body) = send(
        &router,
        Method::PATCH,
        &path,
        Some(json!({"settings":{"notASetting":true}})),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"], "invalid_environment");
    assert_eq!(body["issues"][0]["path"], json!([]));

    let (status, body) = send(
        &router,
        Method::PATCH,
        &path,
        Some(json!({"workspaceSetupCommand":42})),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"], "invalid_environment");
    let rejected_at: String = sqlx::query_scalar(
        "SELECT updated_at::text FROM factory_projects WHERE id = $1::uuid AND org_id = 'local'",
    )
    .bind(PROJECT)
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(rejected_at, sentinel_at);

    let (status, body) = send(&router, Method::GET, &path, None).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body["environment"]["sandboxWorkingDirectory"],
        "/workspace/updated"
    );
    assert_eq!(body["environment"]["workspaceSetupCommand"], "make test");

    let stored: (Option<String>, Option<String>) = sqlx::query_as(
        "SELECT sandbox_working_directory, workspace_setup_command FROM factory_projects WHERE id = $1::uuid AND org_id = 'local'",
    )
    .bind(PROJECT)
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(stored.0.as_deref(), Some("/workspace/updated"));
    assert_eq!(stored.1.as_deref(), Some("make test"));

    let (status, body) = send(
        &router,
        Method::PATCH,
        &format!("{BASE}/{MISSING_PROJECT}/environment"),
        Some(json!([])),
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["error"], "Project not found");
    Ok(())
}

#[tokio::test]
async fn local_build_routes_refuse_external_work_and_report_project_scoped_unavailability()
-> TestResult {
    let fx = fixture().await?;
    seed_project(
        &fx.pool,
        PROJECT,
        "local",
        None,
        None,
        Some("build-input-1"),
        Some("synthetic-inputs"),
    )
    .await?;
    seed_project(
        &fx.pool,
        FOREIGN_PROJECT,
        "other-org",
        None,
        None,
        None,
        None,
    )
    .await?;
    let router = router_for(&fx).await?;
    let builds = format!("{BASE}/{PROJECT}/environment/builds");
    let detail = format!("{builds}/build-input-1");
    let before: (Option<String>, Option<String>) = sqlx::query_as(
        "SELECT last_build_id, last_build_inputs FROM factory_projects WHERE id = $1::uuid AND org_id = 'local'",
    )
    .bind(PROJECT)
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(before.0.as_deref(), Some("build-input-1"));
    assert_eq!(before.1.as_deref(), Some("synthetic-inputs"));

    for path in [builds.as_str(), detail.as_str()] {
        let (status, response) = send(&router, Method::GET, path, None).await?;
        assert_eq!(status, StatusCode::NOT_FOUND, "{path}");
        assert_eq!(response["error"], "no_builds", "{path}");
    }
    let start_build = format!("{BASE}/{PROJECT}/environment/build");
    let (status, response) = send(
        &router,
        Method::POST,
        &start_build,
        Some(json!({"ignored":"local builds are disabled"})),
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{start_build}");
    assert_eq!(response["error"], "no_builds", "{start_build}");

    let after: (Option<String>, Option<String>) = sqlx::query_as(
        "SELECT last_build_id, last_build_inputs FROM factory_projects WHERE id = $1::uuid AND org_id = 'local'",
    )
    .bind(PROJECT)
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(after, before);

    for path in [
        format!("{BASE}/{MISSING_PROJECT}/environment/builds"),
        format!("{BASE}/{FOREIGN_PROJECT}/environment/builds"),
        format!("{BASE}/not-a-uuid/environment/builds"),
    ] {
        let (status, response) = send(&router, Method::GET, &path, None).await?;
        assert_eq!(status, StatusCode::NOT_FOUND, "{path}");
        assert_eq!(response["error"], "Project not found", "{path}");
    }
    for project_id in [MISSING_PROJECT, FOREIGN_PROJECT, "not-a-uuid"] {
        let path = format!("{BASE}/{project_id}/environment/builds/no-such-build");
        let (status, response) = send(&router, Method::GET, &path, None).await?;
        assert_eq!(status, StatusCode::NOT_FOUND, "{path}");
        assert_eq!(response["error"], "Project not found", "{path}");
    }
    for project_id in [MISSING_PROJECT, FOREIGN_PROJECT, "not-a-uuid"] {
        let path = format!("{BASE}/{project_id}/environment/build");
        let (status, response) = send(&router, Method::POST, &path, None).await?;
        assert_eq!(status, StatusCode::NOT_FOUND, "{path}");
        assert_eq!(response["error"], "Project not found", "{path}");
    }
    let after_invalid_builds: (Option<String>, Option<String>) = sqlx::query_as(
        "SELECT last_build_id, last_build_inputs FROM factory_projects WHERE id = $1::uuid AND org_id = 'local'",
    )
    .bind(PROJECT)
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(after_invalid_builds, before);
    Ok(())
}
