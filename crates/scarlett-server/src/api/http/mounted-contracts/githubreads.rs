use super::*;

#[tokio::test]
async fn github_read_routes_return_safe_local_state_without_configured_credentials() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;

    let (status, body) = send(&router, Method::GET, "/web/github/status", None).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["enabled"], false);
    assert_eq!(body["connected"], false);
    assert_eq!(body["installations"], json!([]));
    assert_eq!(body["reason"], "missing_config");

    let (status, body) = send(&router, Method::GET, "/web/github/repos", None).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body, json!({"repos": []}));

    let request = axum::http::Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method(Method::GET)
        .uri("/web/github/repos")
        .header(axum::http::header::HOST, "example.com")
        .body(axum::body::Body::empty())?;
    let response = tower::ServiceExt::oneshot(router, request).await?;
    let status = response.status();
    let body: Value =
        serde_json::from_slice(&axum::body::to_bytes(response.into_body(), 64 * 1024).await?)?;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "{body}");
    assert_eq!(body["error"], "unauthorized");
    Ok(())
}

#[tokio::test]
async fn github_status_read_never_creates_installation_schema() -> TestResult {
    let fx = fixture().await?;
    sqlx::query("DROP TABLE IF EXISTS public.source_control_installations")
        .execute(&fx.pool)
        .await?;
    let router = router_for(&fx).await?;
    let mut configured = crate::units::agent_controller::test_support::storage_at(&fx.url);
    configured.pool = fx.pool.clone();
    configured.github_configured = true;
    let configured_router = crate::units::test_app(configured);

    let (status, body) = send(&router, Method::GET, "/web/github/status", None).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["reason"], "missing_config");
    let table_exists: bool =
        sqlx::query_scalar("SELECT to_regclass('public.source_control_installations') IS NOT NULL")
            .fetch_one(&fx.pool)
            .await?;
    assert!(!table_exists);

    let (status, _) = send(&configured_router, Method::GET, "/web/github/status", None).await?;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    let table_exists: bool =
        sqlx::query_scalar("SELECT to_regclass('public.source_control_installations') IS NOT NULL")
            .fetch_one(&fx.pool)
            .await?;
    assert!(!table_exists);
    Ok(())
}

#[tokio::test]
async fn github_status_startup_migration_is_idempotent_and_preserves_installations() -> TestResult {
    let fx = fixture().await?;
    sqlx::query("DROP TABLE IF EXISTS public.source_control_installations")
        .execute(&fx.pool)
        .await?;
    crate::units::status_voice::ensure_schema(&fx.pool).await?;
    crate::units::status_voice::ensure_schema(&fx.pool).await?;
    sqlx::query("DROP TABLE IF EXISTS public.source_control_installations")
        .execute(&fx.pool)
        .await?;
    sqlx::query("CREATE TABLE source_control_installations (id uuid PRIMARY KEY, integration_id text NOT NULL, org_id text NOT NULL, connected_by_user_id text NOT NULL, external_id text NOT NULL, account_name text NULL, account_type text NULL, provider_metadata jsonb NOT NULL, created_at timestamptz NOT NULL)")
        .execute(&fx.pool)
        .await?;
    crate::units::status_voice::ensure_schema(&fx.pool).await?;
    sqlx::query("INSERT INTO source_control_installations (id, integration_id, org_id, connected_by_user_id, external_id, account_name, account_type, provider_metadata, created_at) VALUES (gen_random_uuid(), 'github', 'local', 'local', '987654', 'fixture-org', 'Organization', '{}'::jsonb, now())")
        .execute(&fx.pool)
        .await?;

    crate::units::status_voice::ensure_schema(&fx.pool).await?;
    let stored: (String, Option<String>, Option<String>) = sqlx::query_as(
        "SELECT external_id, account_name, account_type FROM source_control_installations WHERE integration_id = 'github' AND org_id = 'local'",
    )
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(
        stored,
        (
            "987654".to_owned(),
            Some("fixture-org".to_owned()),
            Some("Organization".to_owned())
        )
    );
    let unique_index: bool = sqlx::query_scalar(
        "SELECT to_regclass('public.source_control_installations_integration_org_external_unique') IS NOT NULL",
    )
    .fetch_one(&fx.pool)
    .await?;
    assert!(unique_index);
    Ok(())
}
#[tokio::test]
async fn github_pat_routes_store_only_synthetic_secret_and_delete_one_kind() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let synthetic_default = "synthetic-test-token-not-a-credential";
    let synthetic_reviewer = "synthetic-reviewer-token-not-a-credential";

    let (status, body) = send(&router, Method::GET, "/web/github/pat", None).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body,
        json!({"configured": false, "reviewerConfigured": false})
    );

    let (status, body) = send(
        &router,
        Method::POST,
        "/web/github/pat",
        Some(json!({"kind": "unexpected", "token": synthetic_default})),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["error"], "kind must be 'default' or 'reviewer'");

    let (status, body) = send(&router, Method::GET, "/web/github/pat", None).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body,
        json!({"configured": false, "reviewerConfigured": false})
    );

    let (status, body) = send(
        &router,
        Method::POST,
        "/web/github/pat",
        Some(json!({"token": synthetic_default})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body,
        json!({"configured": true, "reviewerConfigured": false})
    );

    let (status, body) = send(
        &router,
        Method::POST,
        "/web/github/pat",
        Some(json!({"kind": "reviewer", "token": synthetic_reviewer})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body,
        json!({"configured": true, "reviewerConfigured": true})
    );

    let (status, body) = send(&router, Method::GET, "/web/github/pat", None).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body,
        json!({"configured": true, "reviewerConfigured": true})
    );
    assert!(body.get("token").is_none());

    let stored_config: String = sqlx::query_scalar(
        "SELECT config::text FROM integration_settings WHERE integration_id='github' AND org_id='local' AND user_id='__github_org_settings__'",
    )
    .fetch_one(&fx.pool)
    .await?;
    assert!(!stored_config.contains(synthetic_default));
    assert!(!stored_config.contains(synthetic_reviewer));

    let (status, body) = send(
        &router,
        Method::DELETE,
        "/web/github/pat?kind=default",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body,
        json!({"configured": false, "reviewerConfigured": true})
    );

    let (status, body) = send(&router, Method::DELETE, "/web/github/pat", None).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body,
        json!({"configured": false, "reviewerConfigured": true})
    );

    let (status, body) = send(
        &router,
        Method::DELETE,
        "/web/github/pat?kind=reviewer",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body,
        json!({"configured": false, "reviewerConfigured": false})
    );
    Ok(())
}

#[tokio::test]
async fn github_oauth_connect_and_callback_are_local_redirects_without_credentials() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;

    let (status, headers, body) = raw(&router, Method::GET, "/auth/github/connect", None).await?;
    assert_eq!(status, StatusCode::FOUND);
    assert!(body.is_empty());
    assert_eq!(
        headers
            .get(axum::http::header::LOCATION)
            .and_then(|v| v.to_str().ok()),
        Some("/?github=error")
    );

    let (status, headers, body) = raw(&router, Method::GET, "/auth/github/callback", None).await?;
    assert_eq!(status, StatusCode::FOUND);
    assert!(body.is_empty());
    assert_eq!(
        headers
            .get(axum::http::header::LOCATION)
            .and_then(|v| v.to_str().ok()),
        Some("/?github=error")
    );

    let request = axum::http::Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method(Method::GET)
        .uri("/auth/github/connect")
        .header("origin", "http://localhost")
        .header(axum::http::header::HOST, "localhost")
        .header("sec-fetch-site", "cross-site")
        .body(axum::body::Body::empty())?;
    let response = tower::ServiceExt::oneshot(router, request).await?;
    let status = response.status();
    let body: Value =
        serde_json::from_slice(&axum::body::to_bytes(response.into_body(), 64 * 1024).await?)?;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(body["reason"], "cross_site_request");
    Ok(())
}
