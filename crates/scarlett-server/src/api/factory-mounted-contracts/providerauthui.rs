use super::*;

#[path = "oauthgrants.rs"]
mod oauthgrants;

#[tokio::test]
async fn provider_key_put_and_delete_mutate_only_requested_credential_scopes() -> TestResult {
    let fx = fixture().await?;
    let router = catalog_router(&fx);
    sqlx::query(
        "INSERT INTO custom_providers (id, org_id, created_by, provider_id, name, url, api_key, headers, models, created_at, updated_at) VALUES ($1::uuid, 'local', 'local', 'key-fixture', 'Key fixture', 'http://127.0.0.1:9/not-called', NULL, NULL, $2::jsonb, now(), now())",
    )
    .bind("00000000-0000-4000-8000-0000000000a1")
    .bind(json!(["synthetic-model"]))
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
        if scope == "org" {
            assert_eq!(body["provider"]["orgCredential"], "api_key");
        } else {
            assert!(body["provider"]["orgCredential"].is_null());
        }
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
    Ok(())
}

#[tokio::test]
async fn removed_scarlett_gateway_routes_are_not_found() -> TestResult<()> {
    let fx = fixture().await?;
    let router = catalog_router(&fx);

    let (status, _) = send(
        &router,
        Method::POST,
        "/web/config/providers/scarlett/connect",
        Some(json!({})),
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "connect");

    let (status, _) = send(
        &router,
        Method::GET,
        "/web/config/providers/scarlett/credits",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "credits");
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
    for (session_id, scope) in [
        ("late-user-start", None),
        ("live-org-start", Some("org")),
    ] {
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
    assert!(complete_start(
        &fx.pool,
        "live-org-start",
        &provider_response,
        expiry,
        None,
    )
    .await?);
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
    assert_eq!(sessions, [("live-org-start".to_owned(), Some("org".to_owned()))]);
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
        ["canonical", "claimed", "org", "other-org", "other-provider", "other-user"]
    );
    sqlx::query("DROP TABLE fixture_credential_delete_guard")
        .execute(&fx.pool)
        .await?;

    let (status, body) = send(&router, Method::DELETE, delete_user, None).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(session_ids().await?, ["org", "other-org", "other-provider", "other-user"]);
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
    assert_eq!(session_ids().await?, ["other-org", "other-provider", "other-user"]);
    assert!(credential_scopes().await?.is_empty());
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
