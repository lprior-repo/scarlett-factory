use super::*;

#[path = "oauthgrants.rs"]
mod oauthgrants;

async fn custom_provider_request(
    router: &Router,
    method: Method,
    path: &str,
    body: Value,
) -> TestResult<Value> {
    let request = Request::builder()
        .method(method)
        .uri(path)
        .header(header::HOST, "localhost")
        .header(header::ORIGIN, "http://localhost")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(serde_json::to_vec(&body)?))?;
    let response = router.clone().oneshot(request).await?;
    let status = response.status();
    let bytes = to_bytes(response.into_body(), 65_536).await?;
    let value: Value = serde_json::from_slice(&bytes)?;
    assert_eq!(status, StatusCode::OK, "{value}");
    Ok(value)
}

async fn custom_provider_settings(router: &Router) -> TestResult<Value> {
    let request = Request::builder()
        .method(Method::GET)
        .uri("/web/config/custom-providers")
        .header(header::HOST, "localhost")
        .header(header::ORIGIN, "http://localhost")
        .body(Body::empty())?;
    let response = router.clone().oneshot(request).await?;
    let status = response.status();
    let bytes = to_bytes(response.into_body(), 65_536).await?;
    let body: Value = serde_json::from_slice(&bytes)?;
    assert_eq!(status, StatusCode::OK, "{body}");
    Ok(body)
}

#[tokio::test]
async fn provider_key_put_and_delete_mutate_only_requested_credential_scopes() -> TestResult {
    let fx = fixture().await?;
    crate::units::factory_custom_provider_readiness::ensure_schema(&fx.pool).await?;
    let router = catalog_router(&fx);
    sqlx::query(
        "INSERT INTO custom_providers (id, org_id, created_by, provider_id, name, url, api_key, headers, models, created_at, updated_at) VALUES ($1::uuid, 'local', 'local', 'key-fixture', 'Key fixture', 'http://127.0.0.1:9/not-called', NULL, NULL, $2::jsonb, now(), now())",
    )
    .bind("00000000-0000-4000-8000-0000000000a1")
    .bind(json!(["synthetic-model"]))
    .execute(&fx.pool)
    .await?;
    let storage =
        crate::units::factory_scarlett_api_agent_controller::test_support::storage_at(&fx.url);
    let user_key = storage
        .sandbox_env_key
        .encrypt(&"synthetic embedded user key")?;
    let other_user_key = storage
        .sandbox_env_key
        .encrypt(&"synthetic embedded other-user key")?;
    let org_key = storage
        .sandbox_env_key
        .encrypt(&"synthetic embedded org key")?;
    let headers = storage.sandbox_env_key.encrypt(&json!([
        {"name":"X-Fixture","value":"synthetic-header","secret":true}
    ]))?;
    sqlx::query(
        "INSERT INTO user_custom_providers (id, org_id, user_id, created_by, provider_id, name, url, api_key, headers, models, created_at, updated_at) \
         VALUES ($1::uuid, 'local', 'local', 'local', 'key-fixture', 'Personal key fixture', 'http://127.0.0.1:9/not-called', $2, $3, $4::jsonb, now(), now()), \
                ($5::uuid, 'local', 'other-fixture-user', 'other-fixture-user', 'key-fixture', 'Other user key fixture', 'http://127.0.0.1:9/not-called', $6, $3, $4::jsonb, now(), now())",
    )
    .bind("00000000-0000-4000-8000-0000000000a2")
    .bind(&user_key)
    .bind(&headers)
    .bind(json!(["personal-model", "preserved-models"]))
    .bind("00000000-0000-4000-8000-0000000000a3")
    .bind(&other_user_key)
    .execute(&fx.pool)
    .await?;
    sqlx::query(
        "UPDATE custom_providers SET api_key = $2, headers = $3, models = $4::jsonb \
         WHERE org_id = 'local' AND provider_id = 'key-fixture'",
    )
    .bind("key-fixture")
    .bind(&org_key)
    .bind(&headers)
    .bind(json!(["org-model", "preserved-models"]))
    .execute(&fx.pool)
    .await?;

    for (scope, marker) in [
        ("user", "test-only-not-a-real-user-credential"),
        ("org", "test-only-not-a-real-org-credential"),
    ] {
        let (status, body) = send(
            &router,
            Method::PUT,
            "/web/config/providers/key-fixture/key",
            Some(json!({"key": marker, "scope": scope})),
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["ok"], true);
        assert_eq!(body["provider"]["provider"], "key-fixture");
        assert_eq!(body["provider"]["source"], "stored-user");
        assert_eq!(body["provider"]["userCredential"], "api_key");
        assert_eq!(body["provider"]["orgCredential"], "api_key");
        assert!(!body.to_string().contains(marker));
    }

    let (status, body) = send(
        &router,
        Method::DELETE,
        "/web/config/providers/key-fixture/key?scope=user",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["provider"]["source"], "stored-org");
    assert!(body["provider"]["userCredential"].is_null());
    assert_eq!(body["provider"]["orgCredential"], "api_key");
    let (status, listing) = send(&router, Method::GET, "/web/config/providers", None).await?;
    assert_eq!(status, StatusCode::OK, "{listing}");
    let listed = listing["providers"]
        .as_array()
        .and_then(|providers| {
            providers
                .iter()
                .find(|provider| provider["provider"] == "key-fixture")
        })
        .ok_or("provider key listing omitted custom provider")?;
    assert_eq!(listed["source"], body["provider"]["source"]);
    assert_eq!(listed["userCredential"], body["provider"]["userCredential"]);
    assert_eq!(listed["orgCredential"], body["provider"]["orgCredential"]);
    let user_rows: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM model_provider_credentials \
         WHERE org_id = 'local' AND provider = 'key-fixture' AND user_id = 'local'",
    )
    .fetch_one(&fx.pool)
    .await?;
    let org_rows: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM model_provider_credentials \
         WHERE org_id = 'local' AND provider = 'key-fixture' AND user_id IS NULL",
    )
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(user_rows, 0);
    assert_eq!(org_rows, 1);
    let providers = custom_provider_settings(&router).await?;
    let providers = providers["providers"]
        .as_array()
        .ok_or("custom provider settings omitted providers")?;
    let personal = providers
        .iter()
        .find(|entry| entry["id"] == "key-fixture" && entry["scope"] == "user")
        .ok_or("personal custom provider row was removed")?;
    let shared = providers
        .iter()
        .find(|entry| entry["id"] == "key-fixture" && entry["scope"] == "org")
        .ok_or("organization custom provider row was removed")?;
    assert_eq!(personal["hasApiKey"], false);
    assert_eq!(personal["headers"][0]["name"], "X-Fixture");
    assert_eq!(
        personal["models"],
        json!(["personal-model", "preserved-models"])
    );
    assert_eq!(shared["hasApiKey"], true);
    assert_eq!(shared["models"], json!(["org-model", "preserved-models"]));
    let other_user_secret: Option<String> = sqlx::query_scalar(
        "SELECT api_key FROM user_custom_providers WHERE org_id = 'local' AND user_id = 'other-fixture-user' AND provider_id = 'key-fixture'",
    )
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(other_user_secret.as_deref(), Some(other_user_key.as_str()));
    let personal_secret: Option<String> = sqlx::query_scalar(
        "SELECT api_key FROM user_custom_providers WHERE org_id = 'local' AND user_id = 'local' AND provider_id = 'key-fixture'",
    )
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(personal_secret, None);
    let shared_secret: Option<String> = sqlx::query_scalar(
        "SELECT api_key FROM custom_providers WHERE org_id = 'local' AND provider_id = 'key-fixture'",
    )
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(shared_secret.as_deref(), Some(org_key.as_str()));

    let (status, body) = send(
        &router,
        Method::DELETE,
        "/web/config/providers/key-fixture/key?scope=org",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["provider"]["source"], "none");
    let remaining: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM model_provider_credentials \
         WHERE org_id = 'local' AND provider = 'key-fixture'",
    )
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(remaining, 0);
    let (status, listing) = send(&router, Method::GET, "/web/config/providers", None).await?;
    assert_eq!(status, StatusCode::OK, "{listing}");
    let listed = listing["providers"]
        .as_array()
        .and_then(|providers| {
            providers
                .iter()
                .find(|provider| provider["provider"] == "key-fixture")
        })
        .ok_or("provider key listing omitted custom provider")?;
    assert_eq!(listed["source"], body["provider"]["source"]);
    assert_eq!(listed["userCredential"], body["provider"]["userCredential"]);
    assert_eq!(listed["orgCredential"], body["provider"]["orgCredential"]);
    let providers = custom_provider_settings(&router).await?;
    let providers = providers["providers"]
        .as_array()
        .ok_or("custom provider settings omitted providers")?;
    for (scope, models) in [
        ("user", json!(["personal-model", "preserved-models"])),
        ("org", json!(["org-model", "preserved-models"])),
    ] {
        let provider = providers
            .iter()
            .find(|entry| entry["id"] == "key-fixture" && entry["scope"] == scope)
            .ok_or("custom provider row was removed")?;
        assert_eq!(provider["hasApiKey"], false);
        assert_eq!(provider["models"], models);
        assert_eq!(provider["headers"][0]["name"], "X-Fixture");
    }
    let other_user_secret: Option<String> = sqlx::query_scalar(
        "SELECT api_key FROM user_custom_providers WHERE org_id = 'local' AND user_id = 'other-fixture-user' AND provider_id = 'key-fixture'",
    )
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(other_user_secret.as_deref(), Some(other_user_key.as_str()));
    Ok(())
}

#[tokio::test]
async fn provider_key_delete_reports_embedded_org_key_after_user_revoke() -> TestResult {
    let fx = fixture().await?;
    crate::units::factory_custom_provider_readiness::ensure_schema(&fx.pool).await?;
    let router = catalog_router(&fx);
    let saved = custom_provider_request(
        &router,
        Method::POST,
        "/web/config/custom-providers",
        json!({
            "name":"Mixed key fixture",
            "url":"https://fixture.example.invalid/v1",
            "apiKey":"synthetic-user-key",
            "models":["synthetic-model"],
            "check":false
        }),
    )
    .await?;
    let provider_id = saved["provider"]["id"]
        .as_str()
        .ok_or("custom provider save omitted provider id")?;
    let storage =
        crate::units::factory_scarlett_api_agent_controller::test_support::storage_at(&fx.url);
    let org_key = storage.sandbox_env_key.encrypt(&"synthetic-org-only-key")?;
    sqlx::query(
        "INSERT INTO custom_providers (id, org_id, created_by, provider_id, name, url, api_key, headers, models, created_at, updated_at) VALUES ($1::uuid, 'local', 'local', $2, 'Mixed key fixture', 'https://fixture.example.invalid/v1', $3, NULL, $4::jsonb, now(), now())",
    )
    .bind("00000000-0000-4000-8000-0000000000b1")
    .bind(provider_id)
    .bind(&org_key)
    .bind(json!(["synthetic-model"]))
    .execute(&fx.pool)
    .await?;

    let (status, deleted) = send(
        &router,
        Method::DELETE,
        &format!("/web/config/providers/{provider_id}/key?scope=user"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{deleted}");
    assert_eq!(deleted["provider"]["source"], "stored-org");
    assert!(deleted["provider"]["userCredential"].is_null());
    assert_eq!(deleted["provider"]["orgCredential"], "api_key");

    let (status, listing) = send(&router, Method::GET, "/web/config/providers", None).await?;
    assert_eq!(status, StatusCode::OK, "{listing}");
    let listed = listing["providers"]
        .as_array()
        .and_then(|providers| {
            providers
                .iter()
                .find(|provider| provider["provider"] == provider_id)
        })
        .ok_or("provider listing omitted mixed-scope provider")?;
    assert_eq!(listed["source"], deleted["provider"]["source"]);
    assert_eq!(
        listed["userCredential"],
        deleted["provider"]["userCredential"]
    );
    assert_eq!(
        listed["orgCredential"],
        deleted["provider"]["orgCredential"]
    );
    let org_secret_before_user_update: Option<String> = sqlx::query_scalar(
        "SELECT api_key FROM custom_providers WHERE org_id = 'local' AND provider_id = $1",
    )
    .bind(provider_id)
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(
        org_secret_before_user_update.as_deref(),
        Some(org_key.as_str())
    );
    let saved_user = custom_provider_request(
        &router,
        Method::POST,
        "/web/config/custom-providers",
        json!({
            "name":"Mixed key fixture",
            "url":"https://fixture.example.invalid/v1",
            "previousId":provider_id,
            "apiKey":"synthetic-recreated-user-key",
            "models":["synthetic-model"],
            "check":false
        }),
    )
    .await?;
    assert_eq!(saved_user["provider"]["id"], provider_id);
    assert_eq!(saved_user["provider"]["hasApiKey"], true);
    let user_secret_before_org_revoke: Option<String> = sqlx::query_scalar(
        "SELECT api_key FROM user_custom_providers WHERE org_id = 'local' AND user_id = 'local' AND provider_id = $1",
    )
    .bind(provider_id)
    .fetch_one(&fx.pool)
    .await?;
    assert!(user_secret_before_org_revoke.is_some());
    let (status, deleted_org) = send(
        &router,
        Method::DELETE,
        &format!("/web/config/providers/{provider_id}/key?scope=org"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{deleted_org}");
    assert_eq!(deleted_org["provider"]["source"], "stored-user");
    assert_eq!(deleted_org["provider"]["userCredential"], "api_key");
    assert!(deleted_org["provider"]["orgCredential"].is_null());
    let user_secret_after_org_revoke: Option<String> = sqlx::query_scalar(
        "SELECT api_key FROM user_custom_providers WHERE org_id = 'local' AND user_id = 'local' AND provider_id = $1",
    )
    .bind(provider_id)
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(user_secret_after_org_revoke, user_secret_before_org_revoke);
    let org_secret_after_revoke: Option<String> = sqlx::query_scalar(
        "SELECT api_key FROM custom_providers WHERE org_id = 'local' AND provider_id = $1",
    )
    .bind(provider_id)
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(org_secret_after_revoke, None);
    let (status, listing) = send(&router, Method::GET, "/web/config/providers", None).await?;
    assert_eq!(status, StatusCode::OK, "{listing}");
    let listed = listing["providers"]
        .as_array()
        .and_then(|providers| {
            providers
                .iter()
                .find(|provider| provider["provider"] == provider_id)
        })
        .ok_or("provider listing omitted user-only provider")?;
    assert_eq!(listed["source"], deleted_org["provider"]["source"]);
    assert_eq!(
        listed["userCredential"],
        deleted_org["provider"]["userCredential"]
    );
    assert_eq!(
        listed["orgCredential"],
        deleted_org["provider"]["orgCredential"]
    );
    Ok(())
}

#[tokio::test]
async fn provider_key_delete_clears_posted_user_only_embedded_credential() -> TestResult {
    let fx = fixture().await?;
    crate::units::factory_custom_provider_readiness::ensure_schema(&fx.pool).await?;
    let router = catalog_router(&fx);
    let saved = custom_provider_request(
        &router,
        Method::POST,
        "/web/config/custom-providers",
        json!({
            "name":"Key only fixture",
            "url":"https://fixture.example.invalid/v1",
            "apiKey":"synthetic-key-only-provider-secret",
            "models":["synthetic-model"],
            "check":false
        }),
    )
    .await?;
    let provider_id = saved["provider"]["id"]
        .as_str()
        .ok_or("custom provider save omitted provider id")?;
    assert_eq!(provider_id, "key-only-fixture");
    let credential_rows: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM model_provider_credentials WHERE org_id = 'local' AND provider = $1",
    )
    .bind(provider_id)
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(credential_rows, 0);

    let (status, before) = send(&router, Method::GET, "/web/config/providers", None).await?;
    assert_eq!(status, StatusCode::OK, "{before}");
    let before = before["providers"]
        .as_array()
        .and_then(|providers| {
            providers
                .iter()
                .find(|provider| provider["provider"] == provider_id)
        })
        .ok_or("provider listing omitted saved provider")?;
    assert_eq!(before["source"], "stored-user");
    assert_eq!(before["userCredential"], "api_key");
    let settings = custom_provider_settings(&router).await?;
    let before_settings = settings["providers"]
        .as_array()
        .and_then(|providers| {
            providers
                .iter()
                .find(|provider| provider["id"] == provider_id)
        })
        .ok_or("custom provider settings omitted saved provider")?;
    assert_eq!(before_settings["hasApiKey"], true);

    let (status, deleted) = send(
        &router,
        Method::DELETE,
        &format!("/web/config/providers/{provider_id}/key?scope=user"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{deleted}");
    assert_eq!(deleted["provider"]["source"], "none");
    assert!(deleted["provider"]["userCredential"].is_null());

    let embedded_key: Option<String> = sqlx::query_scalar(
        "SELECT api_key FROM user_custom_providers WHERE org_id = 'local' AND user_id = 'local' AND provider_id = $1",
    )
    .bind(provider_id)
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(embedded_key, None);

    let (status, listing) = send(&router, Method::GET, "/web/config/providers", None).await?;
    assert_eq!(status, StatusCode::OK, "{listing}");
    let listed = listing["providers"]
        .as_array()
        .and_then(|providers| {
            providers
                .iter()
                .find(|provider| provider["provider"] == provider_id)
        })
        .ok_or("provider listing omitted custom provider")?;
    assert_eq!(listed["source"], "none");
    assert!(listed["userCredential"].is_null());

    let settings = custom_provider_settings(&router).await?;
    let settings = settings["providers"]
        .as_array()
        .and_then(|providers| {
            providers
                .iter()
                .find(|provider| provider["id"] == provider_id)
        })
        .ok_or("custom provider settings omitted saved provider")?;
    assert_eq!(settings["hasApiKey"], false);
    assert_eq!(settings["models"], json!(["synthetic-model"]));
    Ok(())
}

#[tokio::test]
async fn removed_scarlett_gateway_routes_are_not_found() -> TestResult<()> {
    let fx = fixture().await?;
    let router = catalog_router(&fx);

    let (status, headers, body) = raw(
        &router,
        Method::POST,
        "/web/config/providers/scarlett/connect",
        Some(json!({})),
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "connect");
    assert_eq!(headers[header::CONTENT_TYPE], "text/plain; charset=UTF-8");
    assert_eq!(body, "404 Not Found");

    let (status, headers, body) = raw(
        &router,
        Method::GET,
        "/web/config/providers/scarlett/credits",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "credits");
    assert_eq!(headers[header::CONTENT_TYPE], "text/plain; charset=UTF-8");
    assert_eq!(body, "404 Not Found");
    Ok(())
}

#[tokio::test]
async fn oauth_paste_start_and_session_delete_are_observable_without_finishing_login() -> TestResult
{
    let fx = fixture().await?;
    let router = catalog_router(&fx);

    let (status, started) = send(
        &router,
        Method::POST,
        "/web/config/providers/anthropic/oauth/start",
        Some(json!({"mode": "paste-code", "scope": "org"})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{started}");
    assert_eq!(started["kind"], "paste-code");
    assert!(
        started["url"]
            .as_str()
            .is_some_and(|url| url.starts_with("https://claude.ai/oauth/authorize?"))
    );
    assert!(
        started["instructions"]
            .as_str()
            .is_some_and(|text| text.contains("paste"))
    );
    let session_id = started["sessionId"]
        .as_str()
        .ok_or("missing OAuth session id")?;
    let stored: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM oauth_login_sessions \
         WHERE session_id = $1 AND org_id = 'local' AND user_id = 'local' \
           AND provider = 'anthropic' AND kind = 'paste-code' AND credential_scope = 'org'",
    )
    .bind(session_id)
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(stored, 1);

    let path = format!("/web/config/providers/anthropic/oauth/session/{session_id}");
    let (status, deleted) = send(&router, Method::DELETE, &path, None).await?;
    assert_eq!(status, StatusCode::OK, "{deleted}");
    assert_eq!(deleted, json!({"ok": true}));
    let remaining: i64 =
        sqlx::query_scalar("SELECT count(*) FROM oauth_login_sessions WHERE session_id = $1")
            .bind(session_id)
            .fetch_one(&fx.pool)
            .await?;
    assert_eq!(remaining, 0);

    let (status, absent) = send(&router, Method::DELETE, &path, None).await?;
    assert_eq!(status, StatusCode::OK, "{absent}");
    assert_eq!(absent, json!({"ok": true}));
    Ok(())
}

#[tokio::test]
async fn oauth_complete_poll_and_credential_delete_validate_inputs_and_scope() -> TestResult {
    let fx = fixture().await?;
    let router = catalog_router(&fx);

    let (status, complete) = send(
        &router,
        Method::POST,
        "/web/config/providers/anthropic/oauth/complete",
        Some(json!({"sessionId": "", "code": ""})),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{complete}");
    assert_eq!(
        complete,
        json!({"error": "Missing required fields: sessionId, code"})
    );

    let (status, poll) = send(
        &router,
        Method::POST,
        "/web/config/providers/openai/oauth/poll",
        Some(json!({})),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{poll}");
    assert_eq!(poll, json!({"error": "Missing required field: sessionId"}));

    for (session_id, provider, kind) in [
        ("oauth-complete-wrong-kind", "anthropic", "device-code"),
        ("oauth-poll-wrong-kind", "openai", "paste-code"),
    ] {
        sqlx::query(
            "INSERT INTO oauth_login_sessions \
             (session_id, org_id, user_id, provider, kind, credential_scope, pending, expires_at, created_at) \
             VALUES ($1, 'local', 'local', $2, $3, NULL, '{}'::jsonb, now() + interval '5 minutes', now())",
        )
        .bind(session_id)
        .bind(provider)
        .bind(kind)
        .execute(&fx.pool)
        .await?;
    }
    let (status, wrong_kind_complete) = send(
        &router,
        Method::POST,
        "/web/config/providers/anthropic/oauth/complete",
        Some(json!({"sessionId": "oauth-complete-wrong-kind", "code": "test-only-invalid-code"})),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{wrong_kind_complete}");
    assert_eq!(wrong_kind_complete, json!({"error": "wrong_session_kind"}));
    let (status, wrong_kind_poll) = send(
        &router,
        Method::POST,
        "/web/config/providers/openai/oauth/poll",
        Some(json!({"sessionId": "oauth-poll-wrong-kind"})),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{wrong_kind_poll}");
    assert_eq!(wrong_kind_poll, json!({"error": "wrong_session_kind"}));
    for (session_id, expected_kind) in [
        ("oauth-complete-wrong-kind", "device-code"),
        ("oauth-poll-wrong-kind", "paste-code"),
    ] {
        let stored_kind: Option<String> =
            sqlx::query_scalar("SELECT kind FROM oauth_login_sessions WHERE session_id = $1")
                .bind(session_id)
                .fetch_optional(&fx.pool)
                .await?;
        assert_eq!(
            stored_kind.as_deref(),
            Some(expected_kind),
            "wrong-kind request must leave {session_id} stored"
        );
    }

    for (scope, marker) in [
        ("user", "test-only-not-a-real-oauth-user-credential"),
        ("org", "test-only-not-a-real-oauth-org-credential"),
    ] {
        let (status, body) = send(
            &router,
            Method::PUT,
            "/web/config/providers/openai/key",
            Some(json!({"key": marker, "scope": scope})),
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{body}");
    }
    let (status, removed) = send(
        &router,
        Method::DELETE,
        "/web/config/providers/openai/oauth?scope=user",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{removed}");
    assert_eq!(removed, json!({"ok": true}));
    let user_rows: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM model_provider_credentials \
         WHERE org_id = 'local' AND provider = 'openai-codex' AND user_id = 'local'",
    )
    .fetch_one(&fx.pool)
    .await?;
    let org_rows: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM model_provider_credentials \
         WHERE org_id = 'local' AND provider = 'openai-codex' AND user_id IS NULL",
    )
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(user_rows, 0);
    assert_eq!(org_rows, 1);
    Ok(())
}

#[tokio::test]
async fn oauth_delete_cancels_reserved_start_before_provider_response() -> TestResult {
    use crate::units::factory_oauth_sessions::{NewLoginReservation, complete_start, reserve};

    let fx = fixture().await?;
    crate::units::factory_model_credential_readiness::ensure_schema(&fx.pool).await?;
    let router = catalog_router(&fx);
    for (scope, marker) in [
        ("user", "delete-start-user-credential-fixture"),
        ("org", "delete-start-org-credential-fixture"),
    ] {
        let (status, body) = send(
            &router,
            Method::PUT,
            "/web/config/providers/openai/key",
            Some(json!({"key": marker, "scope": scope})),
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{body}");
    }
    let expiry = chrono::Utc::now() + chrono::Duration::minutes(5);
    for (session_id, scope) in [("late-user-start", None), ("live-org-start", Some("org"))] {
        reserve(
            &fx.pool,
            NewLoginReservation {
                session_id,
                org_id: "local",
                user_id: "local",
                provider: "openai",
                kind: "device-code",
                credential_scope: scope,
                expires_at: expiry,
            },
        )
        .await?;
    }
    reserve(
        &fx.pool,
        NewLoginReservation {
            session_id: "failed-start",
            org_id: "local",
            user_id: "local",
            provider: "openai",
            kind: "device-code",
            credential_scope: None,
            expires_at: expiry,
        },
    )
    .await?;

    let (status, body) = send(
        &router,
        Method::DELETE,
        "/web/config/providers/openai/oauth?scope=user",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");

    crate::units::factory_oauth_sessions::fail_start(&fx.pool, "failed-start").await?;
    let failed_row: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM oauth_login_sessions WHERE session_id = 'failed-start'",
    )
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(failed_row, 0);

    let provider_response = json!({"device_code": "late-provider-response"});
    assert!(
        !complete_start(
            &fx.pool,
            "late-user-start",
            &provider_response,
            expiry,
            None,
        )
        .await?,
        "a provider response arriving after deletion must not revive its reservation"
    );
    assert!(complete_start(&fx.pool, "live-org-start", &provider_response, expiry, None,).await?);
    assert!(
        !complete_start(
            &fx.pool,
            "live-org-start",
            &json!({"device_code": "stale-provider-response"}),
            expiry,
            None,
        )
        .await?,
        "provider completion must be accepted only once for a live reservation"
    );

    let sessions: Vec<(String, Option<String>)> = sqlx::query_as(
        "SELECT session_id, credential_scope FROM oauth_login_sessions
         WHERE org_id = 'local' AND provider = 'openai' ORDER BY session_id",
    )
    .fetch_all(&fx.pool)
    .await?;
    assert_eq!(
        sessions,
        [("live-org-start".to_owned(), Some("org".to_owned()))]
    );
    let credentials: Vec<Option<String>> = sqlx::query_scalar(
        "SELECT user_id FROM model_provider_credentials
         WHERE org_id = 'local' AND provider = 'openai-codex' ORDER BY user_id NULLS FIRST",
    )
    .fetch_all(&fx.pool)
    .await?;
    assert_eq!(credentials, [None]);
    Ok(())
}

#[tokio::test]
async fn oauth_delete_cancels_only_matching_sessions_and_blocks_late_completion() -> TestResult {
    use crate::units::factory_model_credential_write::{Tenant, finish_oauth};
    use crate::units::factory_oauth_sessions::{Owner, claim};

    let fx = fixture().await?;
    let router = catalog_router(&fx);
    for scope in ["user", "org"] {
        let (status, body) = send(
            &router,
            Method::PUT,
            "/web/config/providers/openai/key",
            Some(json!({"key": "disposable-fixture-only", "scope": scope})),
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{body}");
    }
    sqlx::query(
        "INSERT INTO oauth_login_sessions
         (session_id, org_id, user_id, provider, kind, credential_scope, pending, expires_at, created_at)
         SELECT id, org_id, user_id, provider, 'device-code', scope, '{}'::jsonb,
                now() + interval '5 minutes', now()
         FROM (VALUES ('claimed', 'local', 'local', 'openai', NULL),
                      ('canonical', 'local', 'local', 'openai-codex', 'user'),
                      ('org', 'local', 'another-user', 'openai', 'org'),
                      ('other-user', 'local', 'another-user', 'openai', NULL),
                      ('other-org', 'other-org', 'local', 'openai', NULL),
                      ('other-provider', 'local', 'local', 'anthropic', NULL))
         AS sessions(id, org_id, user_id, provider, scope)",
    )
    .execute(&fx.pool)
    .await?;
    let claimed = claim(
        &fx.pool,
        "claimed",
        Owner {
            org_id: "local",
            user_id: "local",
            provider: "openai",
            kind: "device-code",
        },
        chrono::Utc::now(),
    )
    .await?
    .ok_or("fixture device poll must claim the session before deletion")?;
    let session_ids = || {
        sqlx::query_scalar::<_, String>("SELECT session_id FROM oauth_login_sessions ORDER BY 1")
            .fetch_all(&fx.pool)
    };

    let delete_user = "/web/config/providers/openai-codex/oauth?scope=user";
    sqlx::query(
        "CREATE TABLE fixture_credential_delete_guard
         (credential_id UUID REFERENCES model_provider_credentials(id))",
    )
    .execute(&fx.pool)
    .await?;
    sqlx::query(
        "INSERT INTO fixture_credential_delete_guard
         SELECT id FROM model_provider_credentials
         WHERE org_id = 'local' AND user_id = 'local' AND provider = 'openai-codex'",
    )
    .execute(&fx.pool)
    .await?;
    let (status, body) = send(&router, Method::DELETE, delete_user, None).await?;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{body}");
    assert_eq!(
        session_ids().await?,
        [
            "canonical",
            "claimed",
            "org",
            "other-org",
            "other-provider",
            "other-user"
        ]
    );
    sqlx::query("DROP TABLE fixture_credential_delete_guard")
        .execute(&fx.pool)
        .await?;

    let (status, body) = send(&router, Method::DELETE, delete_user, None).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        session_ids().await?,
        ["org", "other-org", "other-provider", "other-user"]
    );
    let storage =
        crate::units::factory_scarlett_api_agent_controller::test_support::storage_at(&fx.url);
    let credential = json!({"type": "oauth", "access": "disposable-fixture-only"});
    let tenant = Tenant {
        org_id: &claimed.org_id,
        user_id: Some(&claimed.user_id),
    };
    assert!(
        !finish_oauth(
            &fx.pool,
            &storage.sandbox_env_key,
            tenant,
            "openai-codex",
            "claimed",
            &credential,
        )
        .await?
    );
    let credential_scopes = || {
        sqlx::query_scalar::<_, Option<String>>(
            "SELECT user_id FROM model_provider_credentials
             WHERE org_id = 'local' AND provider = 'openai-codex'",
        )
        .fetch_all(&fx.pool)
    };
    assert_eq!(credential_scopes().await?, [None]);

    let (status, body) = send(
        &router,
        Method::DELETE,
        "/web/config/providers/openai/oauth?scope=org",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        session_ids().await?,
        ["other-org", "other-provider", "other-user"]
    );
    assert!(credential_scopes().await?.is_empty());
    Ok(())
}

#[tokio::test]
async fn key_delete_cancels_pending_logins_in_the_same_transaction() -> TestResult {
    use crate::units::factory_model_credential_write::{Tenant, finish_oauth};

    let fx = fixture().await?;
    let router = catalog_router(&fx);
    let key = "/web/config/providers/openai/key";
    let (status, body) = send(
        &router,
        Method::PUT,
        key,
        Some(json!({"key": "disposable-fixture-only"})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    sqlx::query(
        "INSERT INTO oauth_login_sessions
         (session_id, org_id, user_id, provider, kind, credential_scope, pending, expires_at, created_at)
         SELECT id, org_id, user_id, provider, 'device-code', scope, '{}'::jsonb,
                now() + interval '5 minutes', now()
         FROM (VALUES ('alias', 'local', 'local', 'openai', NULL),
                      ('canonical', 'local', 'local', 'openai-codex', 'user'),
                      ('org', 'local', 'local', 'openai', 'org'),
                      ('other-user', 'local', 'another-user', 'openai', NULL),
                      ('other-provider', 'local', 'local', 'anthropic', NULL))
         AS sessions(id, org_id, user_id, provider, scope)",
    )
    .execute(&fx.pool)
    .await?;
    let session_ids = || {
        sqlx::query_scalar::<_, String>("SELECT session_id FROM oauth_login_sessions ORDER BY 1")
            .fetch_all(&fx.pool)
    };
    let credentials = || {
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM model_provider_credentials")
            .fetch_one(&fx.pool)
    };

    sqlx::raw_sql(
        "CREATE TABLE fixture_credential_delete_guard
            (credential_id UUID REFERENCES model_provider_credentials(id));
         INSERT INTO fixture_credential_delete_guard SELECT id FROM model_provider_credentials",
    )
    .execute(&fx.pool)
    .await?;
    let (status, body) = send(&router, Method::DELETE, key, None).await?;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{body}");
    assert_eq!(credentials().await?, 1);
    assert_eq!(
        session_ids().await?,
        ["alias", "canonical", "org", "other-provider", "other-user"]
    );
    sqlx::query("DROP TABLE fixture_credential_delete_guard")
        .execute(&fx.pool)
        .await?;

    for _ in 0..2 {
        let (status, body) = send(&router, Method::DELETE, key, None).await?;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(
            session_ids().await?,
            ["org", "other-provider", "other-user"]
        );
    }
    let storage =
        crate::units::factory_scarlett_api_agent_controller::test_support::storage_at(&fx.url);
    assert!(
        !finish_oauth(
            &fx.pool,
            &storage.sandbox_env_key,
            Tenant {
                org_id: "local",
                user_id: Some("local")
            },
            "openai-codex",
            "alias",
            &json!({"type": "oauth", "access": "disposable-fixture-only"}),
        )
        .await?
    );
    assert_eq!(credentials().await?, 0);

    let (status, body) = send(&router, Method::DELETE, &format!("{key}?scope=org"), None).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(session_ids().await?, ["other-provider", "other-user"]);
    Ok(())
}

#[tokio::test]
async fn custom_provider_check_rejects_query_url_before_any_connection_attempt() -> TestResult {
    let fx = fixture().await?;
    let router = catalog_router(&fx);

    let (status, body) = send(
        &router,
        Method::POST,
        "/web/config/custom-providers/check",
        Some(json!({
            "url": "http://127.0.0.1:9/v1?token=not-a-secret",
            "name": "Local probe"
        })),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(
        body,
        json!({"error": "url must not have a query string or fragment"})
    );
    Ok(())
}
