use super::*;

const PROJECT: &str = "a6100000-0000-4000-8000-000000000001";
const INSTALLATION: &str = "a6200000-0000-4000-8000-000000000001";
const REPOSITORY: &str = "a6300000-0000-4000-8000-000000000001";

#[path = "intakecatalog/github.rs"]
mod github;

async fn intake_router(fx: &Fixture) -> TestResult<Router> {
    crate::units::intake_init::ensure_schema(&fx.pool)
        .await
        .map_err(|error| format!("failed to initialize intake schema: {error}"))?;
    let mut storage = crate::units::agent_controller::test_support::storage_at(&fx.url);
    storage.pool = fx.pool.clone();
    storage.session_repository_registered = true;
    storage.native_features = true;
    storage.integrations = &["github", "gitlab"];
    Ok(crate::units::test_app(storage))
}

async fn malformed_json(router: &Router, path: &str) -> TestResult<(StatusCode, Value)> {
    let request = Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method(Method::PUT)
        .uri(path)
        .header("origin", "http://localhost")
        .header(header::HOST, "localhost")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from("{"))?;
    let response = router.clone().oneshot(request).await?;
    let status = response.status();
    let bytes = to_bytes(response.into_body(), 64 * 1024).await?;
    Ok((status, serde_json::from_slice(&bytes)?))
}

async fn seed_catalog(pool: &sqlx::PgPool) -> TestResult {
    sqlx::query(
        "INSERT INTO projects (id, org_id, created_by, name, created_at, updated_at) \
         VALUES ($1::uuid, 'local', 'local', 'Intake catalog fixture', now(), now())",
    )
    .bind(PROJECT)
    .execute(pool)
    .await?;
    sqlx::query(
        "INSERT INTO source_control_installations \
         (id, integration_id, org_id, connected_by_user_id, external_id, account_name, account_type, provider_metadata, created_at) \
         VALUES ($1::uuid, 'github', 'local', 'local', '91001', 'catalog-acme', 'Organization', '{}'::jsonb, now())",
    )
    .bind(INSTALLATION)
    .execute(pool)
    .await?;
    sqlx::query(
        "INSERT INTO source_control_repositories \
         (id, installation_id, external_id, slug, default_branch, provider_metadata, created_at, updated_at) \
         VALUES ($1::uuid, $2, '61001', 'catalog-acme/intake', 'release/catalog', '{}'::jsonb, now(), now())",
    )
    .bind(REPOSITORY)
    .bind(INSTALLATION)
    .execute(pool)
    .await?;
    Ok(())
}

#[tokio::test]
async fn intake_bindings_config_and_removed_label_routes_preserve_their_contracts() -> TestResult {
    let fx = fixture().await?;
    let router = intake_router(&fx).await?;
    seed_catalog(&fx.pool).await?;

    let (status, initial_config) = send(&router, Method::GET, "/web/intake/config", None).await?;
    assert_eq!(status, StatusCode::OK, "{initial_config}");
    assert_eq!(
        initial_config["config"]["github"],
        json!({"enabled":false,"sourceIds":null})
    );
    assert_eq!(
        initial_config["config"]["gitlab"],
        json!({"enabled":false,"sourceIds":null})
    );

    let (status, malformed) = malformed_json(&router, "/web/intake/config").await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{malformed}");
    assert_eq!(malformed["error"], "Invalid JSON body");

    let (status, invalid_json_shape) = send(
        &router,
        Method::PUT,
        "/web/intake/config",
        Some(json!({"github":{"enabled":"yes","sourceIds":null}})),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{invalid_json_shape}");
    assert_eq!(invalid_json_shape["error"], "invalid_config");

    let (status, invalid_unknown_integration) = send(
        &router,
        Method::PUT,
        "/web/intake/config",
        Some(json!({"unknown":{"enabled":true,"sourceIds":["repo"]}})),
    )
    .await?;
    assert_eq!(
        status,
        StatusCode::BAD_REQUEST,
        "{invalid_unknown_integration}"
    );
    assert_eq!(invalid_unknown_integration["error"], "invalid_config");

    let (status, empty_unknown_integration) = send(
        &router,
        Method::PUT,
        "/web/intake/config",
        Some(json!({"unknown":{"enabled":false,"sourceIds":null}})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{empty_unknown_integration}");
    assert_eq!(
        empty_unknown_integration["config"],
        initial_config["config"]
    );

    let (status, updated_config) = send(
        &router,
        Method::PUT,
        "/web/intake/config",
        Some(json!({"gitlab":{"enabled":true,"sourceIds":["group/project"]}})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{updated_config}");
    assert_eq!(
        updated_config["config"]["gitlab"],
        json!({"enabled":true,"sourceIds":["group/project"]})
    );
    assert_eq!(
        updated_config["config"]["github"],
        json!({"enabled":false,"sourceIds":null})
    );
    let (status, reloaded_config) = send(&router, Method::GET, "/web/intake/config", None).await?;
    assert_eq!(status, StatusCode::OK, "{reloaded_config}");
    assert_eq!(reloaded_config, updated_config);
    let (status, configured_items) = send(&router, Method::GET, "/web/intake/items", None).await?;
    assert_eq!(status, StatusCode::OK, "{configured_items}");
    assert_eq!(configured_items["items"], json!([]));
    assert_eq!(
        configured_items["failures"].as_array().map(Vec::len),
        Some(1)
    );
    assert_eq!(configured_items["failures"][0]["integrationId"], "gitlab");
    assert_eq!(
        configured_items["failures"][0]["message"],
        "GitLab is not configured"
    );
    let stored_config: Value =
        sqlx::query_scalar("SELECT config FROM intake_org_settings WHERE org_id = 'local'")
            .fetch_one(&fx.pool)
            .await?;
    assert_eq!(
        stored_config["gitlab"]["sourceIds"],
        json!(["group/project"])
    );

    let (status, initial_bindings) =
        send(&router, Method::GET, "/web/intake/bindings", None).await?;
    assert_eq!(status, StatusCode::OK, "{initial_bindings}");
    assert_eq!(initial_bindings["bindings"], json!([]));

    let (status, malformed_binding) = malformed_json(&router, "/web/intake/bindings").await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{malformed_binding}");
    assert_eq!(malformed_binding["error"], "Invalid JSON body");

    let (status, invalid_binding) = send(
        &router,
        Method::PUT,
        "/web/intake/bindings",
        Some(json!({"integrationId":"ghost","sourceId":"source","factoryProjectId":PROJECT})),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{invalid_binding}");
    assert_eq!(invalid_binding["error"], "invalid_binding");

    let (status, labels_unsupported) = send(
        &router,
        Method::PUT,
        "/web/intake/bindings",
        Some(json!({"integrationId":"github","sourceId":REPOSITORY,"factoryProjectId":PROJECT,"labels":["triage"]})),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{labels_unsupported}");
    assert_eq!(labels_unsupported["error"], "invalid_binding");
    assert_eq!(
        labels_unsupported["message"],
        "github bindings do not support label filters."
    );

    let (status, missing_project) = send(
        &router,
        Method::PUT,
        "/web/intake/bindings",
        Some(json!({"integrationId":"github","sourceId":REPOSITORY,"factoryProjectId":"a6100000-0000-4000-8000-000000000099"})),
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{missing_project}");
    assert_eq!(missing_project["error"], "factory_project_not_found");

    let (status, bound) = send(
        &router,
        Method::PUT,
        "/web/intake/bindings",
        Some(json!({"integrationId":"github","sourceId":REPOSITORY,"factoryProjectId":PROJECT})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{bound}");
    let binding = &bound["bindings"][0];
    assert_eq!(bound["bindings"].as_array().map(Vec::len), Some(1));
    assert_eq!(binding["integrationId"], "github");
    assert_eq!(binding["sourceId"], REPOSITORY);
    assert_eq!(binding["factoryProjectId"], PROJECT);
    assert_eq!(binding["labels"], Value::Null);
    let persisted_binding: (String, String, String) = sqlx::query_as(
        "SELECT integration_id, source_id, factory_project_id FROM intake_source_subscriptions \
         WHERE org_id='local'",
    )
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(
        persisted_binding,
        ("github".into(), REPOSITORY.into(), PROJECT.into())
    );
    let (status, reloaded_bindings) =
        send(&router, Method::GET, "/web/intake/bindings", None).await?;
    assert_eq!(status, StatusCode::OK, "{reloaded_bindings}");
    assert_eq!(reloaded_bindings["bindings"], bound["bindings"]);

    let delete_path = format!(
        "/web/intake/bindings?integrationId=github&sourceId={REPOSITORY}&factoryProjectId={PROJECT}"
    );
    let (status, deleted) = send(&router, Method::DELETE, &delete_path, None).await?;
    assert_eq!(status, StatusCode::OK, "{deleted}");
    assert_eq!(deleted["bindings"], json!([]));
    let remaining: i64 =
        sqlx::query_scalar("SELECT count(*) FROM intake_source_subscriptions WHERE org_id='local'")
            .fetch_one(&fx.pool)
            .await?;
    assert_eq!(remaining, 0);

    let missing_binding_delete = format!(
        "/web/intake/bindings?integrationId=github&sourceId={REPOSITORY}&factoryProjectId={PROJECT}"
    );
    let (status, missing_binding) =
        send(&router, Method::DELETE, &missing_binding_delete, None).await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{missing_binding}");
    assert_eq!(missing_binding["error"], "binding_not_found");

    let (status, invalid_delete) = send(
        &router,
        Method::DELETE,
        "/web/intake/bindings?integrationId=ghost&sourceId=source&factoryProjectId=00000000-0000-4000-8000-000000000001",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{invalid_delete}");
    assert_eq!(invalid_delete["error"], "invalid_binding");

    for method in [Method::GET, Method::PUT] {
        let body = (method == Method::PUT).then(|| json!({}));
        let (status, removed) = send(&router, method, "/web/intake/label-routes", body).await?;
        assert_eq!(status, StatusCode::GONE, "{removed}");
        assert_eq!(removed["error"], "label_routes_removed");
        assert!(
            removed["message"]
                .as_str()
                .is_some_and(|message| message.contains("/web/factory/projects/:id/intake-routes"))
        );
    }
    Ok(())
}

#[tokio::test]
async fn intake_requests_do_not_create_schema_before_boot_migration() -> TestResult {
    let fx = fixture().await?;
    sqlx::query(
        "DROP TABLE intake_source_subscriptions, intake_org_settings, intake_data_migrations",
    )
    .execute(&fx.pool)
    .await?;
    let mut storage = crate::units::agent_controller::test_support::storage_at(&fx.url);
    storage.pool = fx.pool.clone();
    storage.session_repository_registered = true;
    storage.native_features = true;
    storage.integrations = &["github", "gitlab"];
    let router = crate::units::test_app(storage);

    let intake_tables: Vec<String> = sqlx::query_scalar(
        "SELECT table_name FROM information_schema.tables WHERE table_schema=current_schema() AND table_name IN ('intake_data_migrations', 'intake_org_settings', 'intake_source_subscriptions') ORDER BY table_name",
    )
    .fetch_all(&fx.pool)
    .await?;
    assert!(
        intake_tables.is_empty(),
        "fixture schema is not missing intake tables: {intake_tables:?}"
    );

    let (status, body) = send(&router, Method::GET, "/web/intake/config", None).await?;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{body}");
    assert_eq!(body["error"], "intake_unavailable");
    let intake_tables: Vec<String> = sqlx::query_scalar(
        "SELECT table_name FROM information_schema.tables WHERE table_schema=current_schema() AND table_name IN ('intake_data_migrations', 'intake_org_settings', 'intake_source_subscriptions') ORDER BY table_name",
    )
    .fetch_all(&fx.pool)
    .await?;
    assert!(
        intake_tables.is_empty(),
        "request created {intake_tables:?}"
    );
    Ok(())
}

#[tokio::test]
async fn intake_upgrade_migrates_older_state_before_request_handling() -> TestResult {
    let fx = fixture().await?;
    seed_catalog(&fx.pool).await?;
    sqlx::query(
        "CREATE TABLE intake_settings (id uuid PRIMARY KEY, org_id text NOT NULL, user_id text NOT NULL, config jsonb NOT NULL, created_at timestamptz NOT NULL, updated_at timestamptz NOT NULL)",
    )
    .execute(&fx.pool)
    .await?;
    sqlx::query(
        "INSERT INTO intake_settings (id, org_id, user_id, config, created_at, updated_at) VALUES (gen_random_uuid(), 'local', 'local', '{\"github\":{\"enabled\":true,\"sourceIds\":[\"legacy\"]}}'::jsonb, now(), now())",
    )
    .execute(&fx.pool)
    .await?;

    sqlx::query(
        "CREATE TABLE intake_source_bindings (id uuid PRIMARY KEY, org_id text NOT NULL, integration_id text NOT NULL, source_id text NOT NULL, factory_project_id text NOT NULL, created_by_user_id text, created_at timestamptz NOT NULL, updated_at timestamptz NOT NULL)",
    )
    .execute(&fx.pool)
    .await?;
    sqlx::query(
        "INSERT INTO intake_source_bindings (id, org_id, integration_id, source_id, factory_project_id, created_by_user_id, created_at, updated_at) VALUES (gen_random_uuid(), 'local', 'github', 'legacy-repo', $1, 'legacy-user', now(), now())",
    )
    .bind(PROJECT)
    .execute(&fx.pool)
    .await?;
    crate::units::intake_init::ensure_schema(&fx.pool)
        .await
        .map_err(|error| format!("failed to initialize intake schema: {error}"))?;
    let migrated: Value =
        sqlx::query_scalar("SELECT config FROM intake_org_settings WHERE org_id = 'local'")
            .fetch_one(&fx.pool)
            .await?;
    assert_eq!(
        migrated["github"],
        json!({"enabled":true,"sourceIds":["legacy"]})
    );
    let older_rows: i64 = sqlx::query_scalar("SELECT count(*) FROM intake_settings")
        .fetch_one(&fx.pool)
        .await?;
    assert_eq!(older_rows, 1);
    let copied: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM intake_source_subscriptions WHERE org_id='local' AND integration_id='github' AND source_id='legacy-repo' AND factory_project_id=$1 AND created_by_user_id='legacy-user'",
    )
    .bind(PROJECT)
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(copied, 1);

    let router = intake_router(&fx).await?;
    for path in [
        "/web/intake/config",
        "/web/intake/bindings",
        "/web/intake/items",
        "/web/intake/sources",
    ] {
        let (status, body) = send(&router, Method::GET, path, None).await?;
        assert!(status.is_success(), "{path}: {body}");
    }
    Ok(())
}

#[tokio::test]
async fn intake_sources_items_and_method_errors_are_bounded_and_round_trip_configuration()
-> TestResult {
    let fx = fixture().await?;
    let router = intake_router(&fx).await?;
    seed_catalog(&fx.pool).await?;

    let (status, sources) = send(&router, Method::GET, "/web/intake/sources", None).await?;
    assert_eq!(status, StatusCode::OK, "{sources}");
    assert_eq!(sources["sources"].as_array().map(Vec::len), Some(1));
    assert_eq!(sources["sources"][0]["integrationId"], "github");
    assert_eq!(sources["sources"][0]["id"], REPOSITORY);
    assert_eq!(sources["sources"][0]["name"], "catalog-acme/intake");
    assert_eq!(sources["sources"][0]["type"], "repository");
    assert_eq!(
        sources["sources"][0]["metadata"]["defaultBranch"],
        "release/catalog"
    );
    assert_eq!(sources["failures"].as_array().map(Vec::len), Some(1));
    assert_eq!(sources["failures"][0]["integrationId"], "gitlab");

    let (status, filtered_sources) = send(
        &router,
        Method::GET,
        "/web/intake/sources?integrationId=github",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{filtered_sources}");
    assert_eq!(filtered_sources["sources"], sources["sources"]);
    assert_eq!(filtered_sources["failures"], json!([]));

    let (status, items_without_selection) =
        send(&router, Method::GET, "/web/intake/items", None).await?;
    assert_eq!(status, StatusCode::OK, "{items_without_selection}");
    assert_eq!(items_without_selection["items"], json!([]));
    assert_eq!(items_without_selection["nextCursor"], Value::Null);
    assert_eq!(items_without_selection["failures"], json!([]));

    let (status, invalid_cursor) = send(
        &router,
        Method::GET,
        "/web/intake/items?cursor=not-a-cursor",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{invalid_cursor}");
    assert_eq!(invalid_cursor["error"], "invalid_cursor");
    let (status, repeated_cursor) = send(
        &router,
        Method::GET,
        "/web/intake/items?cursor=eyJnaXRodWIiOiJjdXJzb3IifQ&cursor=eyJnaXRodWIiOiJvdGhlciJ9",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{repeated_cursor}");
    assert_eq!(repeated_cursor["error"], "invalid_cursor");

    for (method, path) in [
        (Method::PUT, "/web/intake/sources"),
        (
            Method::PATCH,
            "/web/intake/bindings?integrationId=github&sourceId=source&factoryProjectId=00000000-0000-4000-8000-000000000001",
        ),
        (Method::PUT, "/web/intake/items"),
        (Method::POST, "/web/intake/config"),
    ] {
        let (status, _, body) = raw(&router, method, path, Some(json!({}))).await?;
        assert_eq!(status, StatusCode::NOT_FOUND, "{path}: {body:?}");
        assert_eq!(body.as_ref(), b"404 Not Found", "{path}");
    }
    Ok(())
}
