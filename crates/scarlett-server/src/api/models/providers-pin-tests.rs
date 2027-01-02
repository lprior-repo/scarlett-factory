use super::*;

#[tokio::test]
async fn mounted_disconnect_honors_resolved_agent_pins_and_force() -> Result<(), Box<dyn std::error::Error>> {
    let fixture = super::composio_tests::Fixture::start().await;
    let url = fixture.db_url();
    let storage = storage_at(&url);
    crate::fresh_schema::ensure_public_schema(
        &mut *storage
            .pool
            .acquire()
            .await
            .map_err(|e| e.to_string())?,
    )
    .await
    .map_err(|e| e.to_string())?;
    sqlx::query(
        "INSERT INTO scarlett_tool_provider_connections \
         (\"authorId\", \"providerId\", \"connectionId\", toolkit, scope, \"createdAt\", \"updatedAt\") \
         VALUES ('local', 'composio', 'conn-pinned', 'tools', 'per-author', now(), now()), \
                ('local', 'composio', 'conn-array', 'tools', 'per-author', now(), now()), \
                ('local', 'composio', 'conn-not-active', 'tools', 'per-author', now(), now()), \
                ('local', 'composio', 'conn-free', 'tools', 'per-author', now(), now())",
    )
    .execute(&storage.pool)
    .await
    .map_err(|e| e.to_string())?;
    sqlx::query("UPDATE scarlett_tool_provider_connections SET org_id = 'local', project_id = $1::uuid WHERE \"providerId\" = 'composio'")
        .bind(PROJECT_ID).execute(&storage.pool).await.map_err(|e| e.to_string())?;
    crate::units::contract::agent_api::stored_scope::test_support::scope_raw_inserts(&storage.pool)
        .await
        .map_err(|e| e.to_string())?;
    sqlx::query(
        r#"INSERT INTO scarlett_agents
           (id, status, "activeVersionId", "authorId", "createdAt", "updatedAt") VALUES
           ('pin-active-agent', 'published', 'pin-active-version', 'peer-a', now(), now()),
           ('pin-cross-agent', 'published', 'pin-active-version', 'peer-f', now(), now()),
           ('pin-fallback-agent', 'draft', NULL, 'peer-b', now(), now()),
           ('pin-malformed-agent', 'published', 'pin-malformed-version', 'peer-c', now(), now()),
           ('pin-scalar-agent', 'published', 'pin-scalar-version', 'peer-d', now(), now()),
           ('pin-null-agent', 'published', 'pin-null-version', 'peer-e', now(), now())"#,
    )
    .execute(&storage.pool)
    .await
    .map_err(|e| e.to_string())?;
    sqlx::query(
        r#"INSERT INTO scarlett_agent_versions
           (id, "agentId", "versionNumber", name, instructions, model, "toolProviders", "createdAt") VALUES
           ('pin-active-version', 'pin-active-agent', 1, 'Pinned', '', '{}'::jsonb, $1::jsonb, now()),
           ('pin-latest-version', 'pin-active-agent', 2, 'Latest draft', '', '{}'::jsonb, $2::jsonb, now()),
           ('pin-fallback-version', 'pin-fallback-agent', 2, 'Fallback latest', '', '{}'::jsonb, $3::jsonb, now()),
           ('pin-fallback-old-version', 'pin-fallback-agent', 1, 'Fallback older', '', '{}'::jsonb, $6::jsonb, now()),
           ('pin-malformed-version', 'pin-malformed-agent', 1, 'Malformed', '', '{}'::jsonb, $4::jsonb, now()),
           ('pin-scalar-version', 'pin-scalar-agent', 1, 'Scalar', '', '{}'::jsonb, $5::jsonb, now()),
           ('pin-null-version', 'pin-null-agent', 1, 'Null', '', '{}'::jsonb, 'null'::jsonb, now())"#,
    )
    .bind(json!({
        "sample-tools": {"connections": {
            "first": [{"connectionId": "conn-pinned"}, 7, null, {"connectionId": "conn-pinned"}],
            "second": [{"connectionId": "conn-pinned"}]
        }}
    }))
    .bind(json!({"sample-tools": {"connections": {"newer": [{"connectionId": "conn-not-active"}]}}}))
    .bind(json!([{"connections": [[
        {"connectionId": "conn-array"},
        {"connectionId": "conn-pinned"},
        {"connectionId": "conn-pinned"}
    ]]}]))
    .bind(json!({"null-connections": {"connections": null}, "scalar-connections": {"connections": 7}}))
    .bind(json!("invalid-root-shape"))
    .bind(json!({"sample-tools": {"connections": {"old": [{"connectionId": "conn-not-active"}]}}}))
    .execute(&storage.pool)
    .await
    .map_err(|e| e.to_string())?;
    sqlx::query("UPDATE scarlett_agents SET org_id = 'local', project_id = $1::uuid WHERE id LIKE 'pin-%'")
        .bind(PROJECT_ID).execute(&storage.pool).await.map_err(|e| e.to_string())?;
    sqlx::query("UPDATE scarlett_agent_versions SET org_id = 'local', project_id = $1::uuid WHERE id LIKE 'pin-%'")
        .bind(PROJECT_ID).execute(&storage.pool).await.map_err(|e| e.to_string())?;

    let router = fixture.router();
    let (status, body) = json_response(
        delete(
            &router,
            "/api/tool-providers/composio/connections/conn-pinned",
        )
        .await,
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(
        body,
        json!({"error": "Connection conn-pinned is still pinned by 3 agent(s). Pass ?force=true to disconnect anyway."})
    );
    assert!(connection_exists(&storage.pool, "conn-pinned").await);

    let (status, body) = json_response(
        delete(
            &router,
            "/api/tool-providers/composio/connections/conn-pinned?toolkit=wrong",
        )
        .await,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(
        body,
        json!({"error": "You do not have permission to disconnect this connection"})
    );
    assert!(connection_exists(&storage.pool, "conn-pinned").await);

    let (status, body) = json_response(
        delete(
            &router,
            "/api/tool-providers/composio/connections/conn-pinned?force=false",
        )
        .await,
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(
        body,
        json!({"error": "Connection conn-pinned is still pinned by 3 agent(s). Pass ?force=true to disconnect anyway."})
    );
    assert!(connection_exists(&storage.pool, "conn-pinned").await);

    let (status, body) = json_response(
        delete(
            &router,
            "/api/tool-providers/composio/connections/conn-pinned?force=true",
        )
        .await,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, json!({"ok": true, "revoked": true}));
    assert!(!connection_exists(&storage.pool, "conn-pinned").await);

    let (status, body) = json_response(
        delete(
            &router,
            "/api/tool-providers/composio/connections/conn-array",
        )
        .await,
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(
        body,
        json!({"error": "Connection conn-array is still pinned by 1 agent(s). Pass ?force=true to disconnect anyway."})
    );
    assert!(connection_exists(&storage.pool, "conn-array").await);

    for (connection_id, path) in [
        (
            "conn-not-active",
            "/api/tool-providers/composio/connections/conn-not-active",
        ),
        (
            "conn-free",
            "/api/tool-providers/composio/connections/conn-free",
        ),
    ] {
        let (status, body) = json_response(delete(&router, path).await).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body, json!({"ok": true, "revoked": true}));
        assert!(!connection_exists(&storage.pool, connection_id).await);
    }
    Ok(())
}