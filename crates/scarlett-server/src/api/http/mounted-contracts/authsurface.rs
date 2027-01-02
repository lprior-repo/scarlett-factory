use super::*;

fn databaseless_app() -> Router {
    crate::units::test_app(crate::units::agent_controller::test_support::storage_at(
        "postgres://unused@127.0.0.1:1/unneeded",
    ))
}

#[tokio::test]
async fn mounted_auth_capabilities_and_current_user_report_disabled_auth_truthfully() -> TestResult
{
    let fx = fixture().await?;
    let router = router_for(&fx).await?;

    let (status, capabilities) = send(&router, Method::GET, "/api/auth/capabilities", None).await?;
    assert_eq!(status, StatusCode::OK, "{capabilities}");
    assert_eq!(capabilities, json!({"enabled":false,"login":null}));

    let (status, user) = send(&router, Method::GET, "/api/auth/me", None).await?;
    assert_eq!(status, StatusCode::OK, "{user}");
    assert_eq!(user, Value::Null);
    Ok(())
}

#[tokio::test]
async fn mounted_local_user_is_explicit_and_logout_refresh_do_not_claim_success() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;

    let (status, local_user) = send(&router, Method::GET, "/auth/me", None).await?;
    assert_eq!(status, StatusCode::OK, "{local_user}");
    assert_eq!(
        local_user,
        json!({
            "authenticated":true,
            "telemetryEnabled":false,
            "user":{"userId":"local","name":"Local user","organizationId":"local"},
            "provider":"local",
            "builderAccess":{
                "canWriteAgents":true,
                "canWriteSkills":true,
                "canUseFavorites":true,
                "canReadInfrastructure":true
            }
        })
    );

    for (path, message) in [
        ("/api/auth/logout", "Logout not configured"),
        ("/api/auth/refresh", "Session refresh not configured"),
    ] {
        let (status, body) = send(&router, Method::POST, path, None).await?;
        assert_eq!(status, StatusCode::NOT_FOUND, "{path}: {body}");
        assert_eq!(body, json!({"error":message}), "{path}");
    }
    Ok(())
}

#[tokio::test]
async fn mounted_logout_refresh_and_unknown_routes_do_not_read_json_bodies() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    for (method, path, message) in [
        (Method::POST, "/api/auth/logout", "Logout not configured"),
        (
            Method::POST,
            "/api/auth/refresh",
            "Session refresh not configured",
        ),
        (Method::GET, "/api/auth/sso/login", "SSO not configured"),
        (
            Method::GET,
            "/api/auth/roles/admin/permissions",
            "Admin access required",
        ),
    ] {
        let expected = if path.starts_with("/api/auth/roles/") {
            StatusCode::FORBIDDEN
        } else {
            StatusCode::NOT_FOUND
        };
        let request = Request::builder()
            .extension(crate::connection_metadata::loopback())
            .method(method)
            .uri(path)
            .header(header::HOST, "localhost")
            .header(header::ORIGIN, "http://localhost")
            .header("x-scarlett-project", V1_PROJECT)
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from("{"))?;
        let response = timeout(Duration::from_secs(30), router.clone().oneshot(request))
            .await
            .map_err(|error| format!("{path}: request timed out: {error}"))??;
        assert_eq!(response.status(), expected, "{path}");
        let bytes = to_bytes(response.into_body(), 16 * 1024 * 1024).await?;
        assert_eq!(
            serde_json::from_slice::<Value>(&bytes)?,
            json!({"error": message}),
            "{path}"
        );
    }
    Ok(())
}

async fn public_read(
    router: &Router,
    path: &str,
    headers: &[(&str, &str)],
) -> TestResult<(StatusCode, Value)> {
    let mut builder = Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method(Method::GET)
        .uri(path);
    for (name, value) in headers {
        builder = builder.header(*name, *value);
    }
    let response = timeout(
        Duration::from_secs(30),
        router.clone().oneshot(builder.body(Body::empty())?),
    )
    .await??;
    let status = response.status();
    let bytes = to_bytes(response.into_body(), 64 * 1024).await?;
    Ok((status, serde_json::from_slice(&bytes)?))
}

#[tokio::test]
async fn mounted_capabilities_ignore_studio_client_type() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    for client_type in ["studio", "server"] {
        let (status, body) = public_read(
            &router,
            "/api/auth/capabilities",
            &[
                ("host", "localhost"),
                ("origin", "http://localhost"),
                ("x-scarlett-client-type", client_type),
            ],
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{client_type}: {body}");
        assert_eq!(
            body,
            json!({"enabled": false, "login": null}),
            "{client_type}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn mounted_me_is_public_and_null_without_session() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let (status, body) =
        public_read(&router, "/api/auth/me", &[("host", "attacker.example")]).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body, Value::Null);
    Ok(())
}

#[tokio::test]
async fn mounted_auth_dispatch_returns_exact_scarlett_json_errors() -> TestResult {
    let fx = fixture().await?;
    let scoped = router_for(&fx).await?;
    let router = databaseless_app();
    for (method, path, expected_status, expected_body) in [
        (
            Method::GET,
            "/api/auth/nope",
            StatusCode::NOT_FOUND,
            json!({"error":"Not found"}),
        ),
        (
            Method::POST,
            "/api/auth/nope",
            StatusCode::NOT_FOUND,
            json!({"error":"Not found"}),
        ),
        (
            Method::GET,
            "/api/auth/sso",
            StatusCode::NOT_FOUND,
            json!({"error":"Not found"}),
        ),
        (
            Method::POST,
            "/api/auth/sso/unknown",
            StatusCode::NOT_FOUND,
            json!({"error":"Not found"}),
        ),
        (
            Method::GET,
            "/api/auth/sso/callback/extra",
            StatusCode::NOT_FOUND,
            json!({"error":"Not found"}),
        ),
        (
            Method::GET,
            "/api/auth/credentials",
            StatusCode::NOT_FOUND,
            json!({"error":"Not found"}),
        ),
        (
            Method::GET,
            "/api/auth/roles",
            StatusCode::NOT_FOUND,
            json!({"error":"Not found"}),
        ),
        (
            Method::GET,
            "/api/auth/roles/admin",
            StatusCode::NOT_FOUND,
            json!({"error":"Not found"}),
        ),
        (
            Method::GET,
            "/api/auth/roles/admin/permissions/extra",
            StatusCode::NOT_FOUND,
            json!({"error":"Not found"}),
        ),
        (
            Method::GET,
            "/api/auth/roles//permissions",
            StatusCode::NOT_FOUND,
            json!({"error":"Not found"}),
        ),
        (
            Method::GET,
            "/api/auth/credentials/sign-in",
            StatusCode::METHOD_NOT_ALLOWED,
            json!({"error":"Method not allowed"}),
        ),
        (
            Method::GET,
            "/api/auth/credentials/sign-up",
            StatusCode::METHOD_NOT_ALLOWED,
            json!({"error":"Method not allowed"}),
        ),
        (
            Method::POST,
            "/api/auth/sso/login",
            StatusCode::METHOD_NOT_ALLOWED,
            json!({"error":"Method not allowed"}),
        ),
        (
            Method::POST,
            "/api/auth/sso/callback",
            StatusCode::METHOD_NOT_ALLOWED,
            json!({"error":"Method not allowed"}),
        ),
        (
            Method::POST,
            "/api/auth/permission-patterns",
            StatusCode::METHOD_NOT_ALLOWED,
            json!({"error":"Method not allowed"}),
        ),
        (
            Method::GET,
            "/api/auth/logout",
            StatusCode::METHOD_NOT_ALLOWED,
            json!({"error":"Method not allowed"}),
        ),
        (
            Method::GET,
            "/api/auth/refresh",
            StatusCode::METHOD_NOT_ALLOWED,
            json!({"error":"Method not allowed"}),
        ),
        (
            Method::POST,
            "/api/auth/roles/admin/permissions",
            StatusCode::METHOD_NOT_ALLOWED,
            json!({"error":"Method not allowed"}),
        ),
        (
            Method::POST,
            "/api/auth/capabilities",
            StatusCode::METHOD_NOT_ALLOWED,
            json!({"error":"Method not allowed"}),
        ),
        (
            Method::POST,
            "/api/auth/me",
            StatusCode::METHOD_NOT_ALLOWED,
            json!({"error":"Method not allowed"}),
        ),
        (
            Method::DELETE,
            "/api/auth/me",
            StatusCode::METHOD_NOT_ALLOWED,
            json!({"error":"Method not allowed"}),
        ),
    ] {
        let app = if path == "/api/auth/permission-patterns" || path.starts_with("/api/auth/roles/") {
            &scoped
        } else {
            &router
        };
        let (status, headers, bytes) = raw(app, method.clone(), path, None).await?;
        assert_eq!(status, expected_status, "{method} {path}: {bytes:?}");
        assert_eq!(
            serde_json::from_slice::<Value>(&bytes)?,
            expected_body,
            "{method} {path}"
        );
        assert!(
            headers.get(axum::http::header::LOCATION).is_none(),
            "{method} {path} unexpectedly redirected"
        );
    }
    Ok(())
}

#[tokio::test]
async fn mounted_non_loopback_auth_dispatch_preserves_handler_and_loopback_errors() -> TestResult {
    let router = databaseless_app();
    for (method, path, expected_status, expected_body) in [
        (
            Method::GET,
            "/api/auth/capabilities",
            StatusCode::OK,
            json!({"enabled":false,"login":null}),
        ),
        (
            Method::POST,
            "/api/auth/capabilities",
            StatusCode::METHOD_NOT_ALLOWED,
            json!({"error":"Method not allowed"}),
        ),
        (
            Method::DELETE,
            "/api/auth/me",
            StatusCode::METHOD_NOT_ALLOWED,
            json!({"error":"Method not allowed"}),
        ),
        (
            Method::GET,
            "/api/auth/credentials/sign-in",
            StatusCode::METHOD_NOT_ALLOWED,
            json!({"error":"Method not allowed"}),
        ),
        (
            Method::GET,
            "/api/auth/nope",
            StatusCode::NOT_FOUND,
            json!({"error":"Not found"}),
        ),
        (
            Method::GET,
            "/api/auth/sso/callback/extra",
            StatusCode::NOT_FOUND,
            json!({"error":"Not found"}),
        ),
        (
            Method::GET,
            "/api/auth/permission-patterns",
            StatusCode::UNAUTHORIZED,
            json!({"error":"Authentication required."}),
        ),
        (
            Method::POST,
            "/api/auth/permission-patterns",
            StatusCode::UNAUTHORIZED,
            json!({"error":"Authentication required."}),
        ),
        (
            Method::POST,
            "/api/auth/roles/admin/permissions",
            StatusCode::UNAUTHORIZED,
            json!({"error":"Authentication required."}),
        ),
        (
            Method::GET,
            "/api/auth/roles/admin/permissions/extra",
            StatusCode::UNAUTHORIZED,
            json!({"error":"Authentication required."}),
        ),
    ] {
        let request = Request::builder()
            .extension(crate::connection_metadata::loopback())
            .method(method.clone())
            .uri(path)
            .header(header::HOST, "attacker.example")
            .body(Body::empty())?;
        let response = timeout(Duration::from_secs(30), router.clone().oneshot(request)).await??;
        assert_eq!(response.status(), expected_status, "{method} {path}");
        assert!(
            response.headers().get(header::LOCATION).is_none(),
            "{method} {path} unexpectedly redirected"
        );
        let bytes = to_bytes(response.into_body(), 64 * 1024).await?;
        assert_eq!(
            serde_json::from_slice::<Value>(&bytes)?,
            expected_body,
            "{method} {path}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn mounted_unknown_non_auth_api_routes_keep_the_outer_plain_text_404() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let (status, headers, bytes) = raw(
        &router,
        Method::GET,
        "/api/definitely-not-an-auth-route",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(bytes.as_ref(), b"404 Not Found");
    assert_eq!(
        headers
            .get(header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok()),
        Some("text/plain; charset=UTF-8")
    );
    Ok(())
}
