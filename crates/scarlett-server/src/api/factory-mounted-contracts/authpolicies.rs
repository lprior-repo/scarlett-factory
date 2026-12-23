use super::*;

#[tokio::test]
async fn mounted_permission_patterns_and_role_permissions_follow_auth_contracts() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;

    let (status, body) = send(&router, Method::GET, "/api/auth/permission-patterns", None).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let patterns = body["patterns"]
        .as_array()
        .ok_or("permission patterns were not an array")?;
    for expected in [
        "*",
        "agents:read",
        "auth:*",
        "auth:read",
        "stored-skills:share",
    ] {
        assert!(
            patterns
                .iter()
                .any(|pattern| pattern.as_str() == Some(expected)),
            "missing permission pattern {expected}: {body}"
        );
    }
    assert!(patterns.iter().all(Value::is_string), "{body}");

    let (status, role) = send(
        &router,
        Method::GET,
        "/api/auth/roles/admin/permissions",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(role, json!({"error": "Admin access required"}));
    Ok(())
}

#[tokio::test]
async fn mounted_disabled_sso_and_credentials_return_error_contracts() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;

    let (status, login) = send(&router, Method::GET, "/api/auth/sso/login", None).await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(login, json!({"error": "SSO not configured"}));

    let (status, callback_error) = send(
        &router,
        Method::GET,
        "/api/auth/sso/callback?error=access_denied",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        callback_error,
        json!({
            "error": "access_denied",
            "error_description": "The identity provider rejected the sign-in request."
        })
    );

    let (status, headers, body) = raw(
        &router,
        Method::GET,
        "/api/auth/sso/callback?code=code&state=id%7C%252Fstudio",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::FOUND);
    assert_eq!(
        headers
            .get(axum::http::header::LOCATION)
            .and_then(|value| value.to_str().ok()),
        Some("http://localhost/studio?error=sso_not_configured")
    );
    assert!(body.is_empty());

    // Appended to the origin, each of these would name another host.
    for state in ["id%7C%2540evil.example", "id%7C.evil.example"] {
        let path = format!("/api/auth/sso/callback?code=code&state={state}");
        let (status, headers, _) = raw(&router, Method::GET, &path, None).await?;
        assert_eq!(status, StatusCode::FOUND, "{state}");
        assert_eq!(
            headers
                .get(axum::http::header::LOCATION)
                .and_then(|value| value.to_str().ok()),
            Some("http://localhost/?error=sso_not_configured"),
            "{state}"
        );
    }

    for path in [
        "/api/auth/credentials/sign-in",
        "/api/auth/credentials/sign-up",
    ] {
        let (status, response) = send(
            &router,
            Method::POST,
            path,
            Some(json!({"email": "nobody@example.test", "password": "x"})),
        )
        .await?;
        assert_eq!(status, StatusCode::NOT_FOUND, "{path}: {response}");
        assert_eq!(
            response,
            json!({"error": "Credentials authentication not configured"}),
            "{path}"
        );
    }

    for (path, payload, field, message) in [
        (
            "/api/auth/credentials/sign-in",
            json!({"email": "invalid-email", "password": "x"}),
            "email",
            "Invalid email address",
        ),
        (
            "/api/auth/credentials/sign-in",
            json!({"email": "nobody@example.test", "password": ""}),
            "password",
            "String must contain at least 1 character(s)",
        ),
        (
            "/api/auth/credentials/sign-in",
            json!({}),
            "email",
            "Invalid input: expected string, received undefined",
        ),
        (
            "/api/auth/credentials/sign-up",
            json!({"email": "nobody@example.test", "password": "x", "extra": true}),
            "extra",
            "Unrecognized key",
        ),
        (
            "/api/auth/credentials/sign-up",
            json!({"email": "nobody@example.test", "password": "x", "name": 42}),
            "name",
            "Invalid input: expected string, received number",
        ),
    ] {
        let (status, response) = send(&router, Method::POST, path, Some(payload)).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{path}: {response}");
        assert_eq!(
            response,
            json!({
                "error": "Invalid request body",
                "issues": [{"field": field, "message": message}]
            }),
            "{path}"
        );
    }
    Ok(())
}
