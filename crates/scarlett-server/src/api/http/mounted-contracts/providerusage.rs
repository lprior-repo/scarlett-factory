use super::*;

async fn configured_fixture(directory: &tempfile::TempDir) -> ProviderRegistryConfig {
    let mut fixture: Value = serde_json::from_str(include_str!(concat!(
        env!("OUT_DIR"),
        "/provider-registry-test-fixture.json"
    )))
    .expect("parse provider registry fixture");
    fixture["processorProviders"]["sample-processor"]["enabled"] = json!(true);
    fixture["toolProviders"]["sample-tools"]["enabled"] = json!(true);
    let registry_path = directory.path().join("provider-registry.json");
    tokio::fs::write(
        &registry_path,
        serde_json::to_vec(&fixture).expect("serialize provider registry fixture"),
    )
    .await
    .expect("write provider registry fixture");
    ProviderRegistryConfig::new(Some(registry_path))
}

#[tokio::test]
async fn mounted_processor_provider_detail_comes_from_the_configured_registry() {
    let directory = tempfile::tempdir().expect("create provider fixture directory");
    let config = configured_fixture(&directory).await;
    let db = start_db().await;
    let router = mounted(&db.url(), config);

    for path in [
        "/api/processor-providers/sample-processor",
        "/api/processor-providers/sample%2Dprocessor",
    ] {
        let (status, body) = get(&router, path).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(
            body,
            json!({
                "id":"sample-processor",
                "name":"Sample processor",
                "description":"Fixture provider",
                "availablePhases":["inputStep"],
                "configSchema":{"type":"object","properties":{}}
            })
        );
    }
}

#[tokio::test]
async fn mounted_tool_provider_usage_lists_only_resolved_agent_pins_in_requested_toolkit() {
    let directory = tempfile::tempdir().expect("create provider fixture directory");
    let config = configured_fixture(&directory).await;
    let db = start_db().await;
    let url = db.url();
    let storage = storage_at(&url);
    crate::fresh_schema::ensure_public_schema(
        &mut *storage
            .pool
            .acquire()
            .await
            .expect("acquire schema connection"),
    )
    .await
    .expect("create native public schema");
    sqlx::query(
        "INSERT INTO scarlett_tool_provider_connections \
         (\"authorId\", \"providerId\", \"connectionId\", toolkit, scope, \"createdAt\", \"updatedAt\") \
         VALUES ('local', 'sample-tools', 'usage-connection', 'sample', 'per-author', now(), now()),
                ('peer-user', 'sample-tools', 'usage-private', 'sample', 'per-author', now(), now())",
    )
    .execute(&storage.pool)
    .await
    .expect("seed owned provider connection");
    crate::units::contract::agent_api::stored_scope::test_support::scope_raw_inserts(&storage.pool)
        .await
        .expect("scope seeded rows");
    sqlx::query(
        r#"INSERT INTO scarlett_agents
           (id, status, "activeVersionId", "authorId", "createdAt", "updatedAt") VALUES
           ('usage-active-agent', 'published', 'usage-active-version', 'local', now(), now()),
           ('usage-other-toolkit-agent', 'published', 'usage-other-toolkit-version', 'local', now(), now()),
           ('usage-other-provider-agent', 'published', 'usage-other-provider-version', 'local', now(), now())"#,
    )
    .execute(&storage.pool)
    .await
    .expect("seed usage agents");
    sqlx::query(
        r#"INSERT INTO scarlett_agent_versions
           (id, "agentId", "versionNumber", name, instructions, model, "toolProviders", "createdAt") VALUES
           ('usage-active-version', 'usage-active-agent', 1, 'Active pin', '', '{}'::jsonb, $1::jsonb, now()),
           ('usage-active-latest', 'usage-active-agent', 2, 'Newer draft', '', '{}'::jsonb, $2::jsonb, now()),
           ('usage-other-toolkit-version', 'usage-other-toolkit-agent', 1, 'Other toolkit', '', '{}'::jsonb, $3::jsonb, now()),
           ('usage-other-provider-version', 'usage-other-provider-agent', 1, 'Other provider', '', '{}'::jsonb, $4::jsonb, now())"#,
    )
    .bind(json!({"sample-tools":{"connections":{"sample":[{"connectionId":"usage-connection"}]}}}))
    .bind(json!({"sample-tools":{"connections":{"sample":[]}}}))
    .bind(json!({"sample-tools":{"connections":{"other":[{"connectionId":"usage-connection"}]}}}))
    .bind(json!({"another-provider":{"connections":{"sample":[{"connectionId":"usage-connection"}]}}}))
    .execute(&storage.pool)
    .await
    .expect("seed resolved agent configurations");
    for table in ["scarlett_tool_provider_connections", "scarlett_agents", "scarlett_agent_versions"] {
        sqlx::query(&format!("UPDATE {table} SET org_id = 'local', project_id = $1::uuid"))
            .bind(PROJECT_ID).execute(&storage.pool).await.expect("scope usage fixture");
    }

    let router = mounted(&url, config);
    let (status, scoped) = get(
        &router,
        "/api/tool-providers/sample-tools/connections/usage-connection/usage?toolkit=sample",
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{scoped}");
    assert_eq!(
        scoped,
        json!({"agents":[{"id":"usage-active-agent","name":"Active pin"}]})
    );

    let (status, all_toolkits) = get(
        &router,
        "/api/tool-providers/sample-tools/connections/usage-connection/usage",
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{all_toolkits}");
    assert_eq!(
        all_toolkits,
        json!({"agents":[
            {"id":"usage-active-agent","name":"Active pin"},
            {"id":"usage-other-toolkit-agent","name":"Other toolkit"}
        ]})
    );

    let (status, missing) = get(
        &router,
        "/api/tool-providers/sample-tools/connections/unregistered/usage",
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{missing}");
    let (status, denied) = get(
        &router,
        "/api/tool-providers/sample-tools/connections/usage-private/usage",
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{denied}");
    assert_eq!(denied, missing);
    assert_eq!(
        denied,
        json!({"error":"You do not have permission to view usage for this connection"})
    );
}
