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
    assert_eq!(patterns.len(), 137, "{body}");
    assert_eq!(patterns[8], json!("a2a:*"), "{body}");
    assert!(
        patterns.iter().any(|pattern| pattern == "a2a:read"),
        "{body}"
    );
    assert!(
        patterns.iter().any(|pattern| pattern == "a2a:write"),
        "{body}"
    );
    let unique = patterns.iter().collect::<std::collections::HashSet<_>>();
    assert_eq!(unique.len(), patterns.len(), "{body}");

    for path in [
        "/api/auth/roles/admin/permissions",
        "/api/auth/roles/%3Cb%3Ex%3C%2Fb%3E/permissions",
    ] {
        let (status, role) = send(&router, Method::GET, path, None).await?;
        assert_eq!(status, StatusCode::FORBIDDEN, "{path}: {role}");
        assert_eq!(role, json!({"error": "Admin access required"}), "{path}");
    }
    Ok(())
}

#[tokio::test]
async fn mounted_permission_patterns_and_roles_require_loopback() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    for path in [
        "/api/auth/permission-patterns",
        "/api/auth/roles/admin/permissions",
    ] {
        let request = Request::builder()
            .method(Method::GET)
            .uri(path)
            .header(header::HOST, "attacker.example")
            .body(Body::empty())?;
        let response = timeout(Duration::from_secs(30), router.clone().oneshot(request))
            .await
            .map_err(|error| format!("{path}: request timed out: {error}"))??;
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED, "{path}");
        let bytes = to_bytes(response.into_body(), 16 * 1024 * 1024).await?;
        assert_eq!(
            serde_json::from_slice::<Value>(&bytes)?,
            json!({"error": "unauthorized"}),
            "{path}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn mounted_disabled_sso_and_credentials_return_error_contracts() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;

    for path in [
        "/api/auth/sso/login",
        "/api/auth/sso/login?redirect_uri=/studio",
    ] {
        let (status, login) = send(&router, Method::GET, path, None).await?;
        assert_eq!(status, StatusCode::NOT_FOUND, "{path}: {login}");
        assert_eq!(login, json!({"error": "SSO not configured"}), "{path}");
    }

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

    for query in ["", "?code=c&error=access_denied"] {
        let path = format!("/api/auth/sso/callback{query}");
        let (status, response) = send(&router, Method::GET, &path, None).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{path}: {response}");
        assert_eq!(
            response,
            json!({
                "error": "Invalid query parameters",
                "issues": [{"field": "root", "message": "Expected either an authorization code or an OAuth error, but not both"}]
            }),
            "{path}"
        );
    }

    let (status, response) = send(
        &router,
        Method::GET,
        &format!("/api/auth/sso/callback?error={}", "a".repeat(65)),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(response["error"], json!("Invalid query parameters"));
    assert_eq!(response["issues"][0]["field"], json!("error"));
    assert_eq!(
        response["issues"][0]["message"],
        json!("Too big: expected string to have <=64 characters")
    );

    let (status, response) =
        send(&router, Method::GET, "/api/auth/sso/callback?code=", None).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        response["issues"],
        json!([
            {"field": "code", "message": "Too small: expected string to have >=1 characters"},
            {"field": "root", "message": "Expected either an authorization code or an OAuth error, but not both"}
        ])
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

    for state in [
        "id%7C%2540evil.example",
        "id%7C.evil.example",
        "id%7C%252Fstudio%7Cignored",
        "id%7C%25zz",
    ] {
        let path = format!("/api/auth/sso/callback?code=code&state={state}");
        let (status, headers, _) = raw(&router, Method::GET, &path, None).await?;
        assert_eq!(status, StatusCode::FOUND, "{state}");
        let location = headers
            .get(axum::http::header::LOCATION)
            .and_then(|value| value.to_str().ok());
        if state == "id%7C%252Fstudio%7Cignored" {
            assert_eq!(location, Some("http://localhost/studio?error=sso_not_configured"));
        } else {
            assert_eq!(
                location,
                Some("http://localhost/?error=sso_not_configured"),
                "{state}"
            );
        }
    }

    for path in [
        "/api/auth/credentials/sign-in",
        "/api/auth/credentials/sign-up",
    ] {
        let (status, response) = send(
            &router,
            Method::POST,
            path,
            Some(json!({"email": "nobody@example.test", "password": "**redacted**"})),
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
            json!({"email": "invalid-email", "password": "**redacted**"}),
            "email",
            "Invalid email address",
        ),
        (
            "/api/auth/credentials/sign-in",
            json!({"email": "nobody@example.test", "password": ""}),
            "password",
            "Too small: expected string to have >=1 characters",
        ),
        (
            "/api/auth/credentials/sign-up",
            json!({"email": true, "password": "**redacted**"}),
            "email",
            "Invalid input: expected string, received boolean",
        ),
        (
            "/api/auth/credentials/sign-up",
            json!({"email": "nobody@example.test", "password": "**redacted**", "name": 42}),
            "name",
            "Invalid input: expected string, received number",
        ),
        (
            "/api/auth/credentials/sign-up",
            json!({"email": "nobody@example.test", "password": "**redacted**", "name": null}),
            "name",
            "Invalid input: expected string, received null",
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

    for path in [
        "/api/auth/credentials/sign-in",
        "/api/auth/credentials/sign-up",
    ] {
        let (status, response) = send(&router, Method::POST, path, Some(json!({}))).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{path}: {response}");
        assert_eq!(
            response,
            json!({
                "error": "Invalid request body",
                "issues": [
                    {"field": "email", "message": "Invalid input: expected string, received undefined"},
                    {"field": "password", "message": "Invalid input: expected string, received undefined"}
                ]
            }),
            "{path}"
        );

        let (status, response) = send(
            &router,
            Method::POST,
            path,
            Some(json!({"email": "bad", "password": ""})),
        )
        .await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{path}: {response}");
        assert_eq!(
            response,
            json!({
                "error": "Invalid request body",
                "issues": [
                    {"field": "email", "message": "Invalid email address"},
                    {"field": "password", "message": "Too small: expected string to have >=1 characters"}
                ]
            }),
            "{path}"
        );

        let (status, response) = send(
            &router,
            Method::POST,
            path,
            Some(json!({"email": "nobody@example.test", "password": "**redacted**", "extra": true})),
        )
        .await?;
        assert_eq!(status, StatusCode::NOT_FOUND, "{path}: {response}");
        assert_eq!(
            response,
            json!({"error": "Credentials authentication not configured"}),
            "{path}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn mounted_credentials_report_distinct_json_parser_diagnostics() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let mut messages = Vec::new();
    for body in ["{", "{\"a\":"] {
        let request = Request::builder()
            .method(Method::POST)
            .uri("/api/auth/credentials/sign-in")
            .header(header::HOST, "localhost")
            .header(header::ORIGIN, "http://localhost")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body))?;
        let response = timeout(Duration::from_secs(30), router.clone().oneshot(request))
            .await
            .map_err(|error| format!("credentials parser: request timed out: {error}"))??;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{body}");
        let bytes = to_bytes(response.into_body(), 16 * 1024 * 1024).await?;
        let response: Value = serde_json::from_slice(&bytes)?;
        assert_eq!(response["error"], json!("Invalid request body"), "{body}");
        assert_eq!(response["issues"][0]["field"], json!("body"), "{body}");
        messages.push(
            response["issues"][0]["message"]
                .as_str()
                .ok_or("parser message was not a string")?
                .to_owned(),
        );
    }
    assert_ne!(messages[0], messages[1]);
    Ok(())
}
