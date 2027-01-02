use super::*;

const UPSTREAM_PERMISSION_PATTERNS: [&str; 137] = [
    "*",
    "*:create",
    "*:delete",
    "*:execute",
    "*:publish",
    "*:read",
    "*:share",
    "*:write",
    "a2a:*",
    "agent-builder:*",
    "agent-controller:*",
    "agents:*",
    "auth:*",
    "background-tasks:*",
    "channels:*",
    "datasets:*",
    "embedders:*",
    "experiments:*",
    "infrastructure:*",
    "knowledge:*",
    "logs:*",
    "mcp:*",
    "memory:*",
    "observability:*",
    "processor-providers:*",
    "processors:*",
    "schedules:*",
    "scores:*",
    "stored-agents:*",
    "stored-mcp-clients:*",
    "stored-prompt-blocks:*",
    "stored-scorers:*",
    "stored-skills:*",
    "stored-workflows:*",
    "stored-workspaces:*",
    "system:*",
    "tool-providers:*",
    "tools:*",
    "vector:*",
    "vectors:*",
    "workflows:*",
    "workspaces:*",
    "a2a:read",
    "a2a:write",
    "agent-builder:execute",
    "agent-builder:read",
    "agent-builder:write",
    "agent-controller:execute",
    "agent-controller:read",
    "agents:create",
    "agents:delete",
    "agents:execute",
    "agents:read",
    "agents:write",
    "auth:read",
    "background-tasks:execute",
    "background-tasks:read",
    "channels:read",
    "channels:write",
    "datasets:delete",
    "datasets:execute",
    "datasets:read",
    "datasets:write",
    "embedders:read",
    "experiments:delete",
    "experiments:read",
    "infrastructure:read",
    "knowledge:read",
    "logs:read",
    "mcp:execute",
    "mcp:read",
    "mcp:write",
    "memory:delete",
    "memory:execute",
    "memory:read",
    "memory:write",
    "observability:delete",
    "observability:read",
    "observability:write",
    "processor-providers:read",
    "processors:execute",
    "processors:read",
    "schedules:delete",
    "schedules:execute",
    "schedules:read",
    "schedules:write",
    "scores:read",
    "scores:write",
    "stored-agents:delete",
    "stored-agents:publish",
    "stored-agents:read",
    "stored-agents:write",
    "stored-mcp-clients:delete",
    "stored-mcp-clients:publish",
    "stored-mcp-clients:read",
    "stored-mcp-clients:write",
    "stored-prompt-blocks:delete",
    "stored-prompt-blocks:publish",
    "stored-prompt-blocks:read",
    "stored-prompt-blocks:write",
    "stored-scorers:delete",
    "stored-scorers:publish",
    "stored-scorers:read",
    "stored-scorers:write",
    "stored-skills:delete",
    "stored-skills:publish",
    "stored-skills:read",
    "stored-skills:write",
    "stored-workflows:read",
    "stored-workflows:write",
    "stored-workspaces:delete",
    "stored-workspaces:read",
    "stored-workspaces:write",
    "system:read",
    "tool-providers:delete",
    "tool-providers:read",
    "tool-providers:write",
    "tools:execute",
    "tools:read",
    "vector:delete",
    "vector:execute",
    "vector:read",
    "vector:write",
    "vectors:read",
    "workflows:delete",
    "workflows:execute",
    "workflows:read",
    "workflows:write",
    "workspaces:delete",
    "workspaces:read",
    "workspaces:write",
    "stored:*",
    "stored:read",
    "stored:write",
    "stored:delete",
    "stored-agents:share",
    "stored-skills:share",
];

const MARKER: &str = "Zq7Xv9Kp2Wm4";

fn databaseless_app() -> Router {
    crate::units::test_app(crate::units::agent_controller::test_support::storage_at(
        "postgres://unused@127.0.0.1:1/unneeded",
    ))
}

async fn post_json_text(
    router: &Router,
    path: &str,
    body: Vec<u8>,
) -> TestResult<(StatusCode, String)> {
    let request = Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method(Method::POST)
        .uri(path)
        .header(header::HOST, "localhost")
        .header(header::ORIGIN, "http://localhost")
        .header(header::CONTENT_TYPE, "application/json")
        .header("x-scarlett-project", V1_PROJECT)
        .body(Body::from(body))?;
    let response = timeout(Duration::from_secs(30), router.clone().oneshot(request)).await??;
    let status = response.status();
    let bytes = to_bytes(response.into_body(), 64 * 1024).await?;
    Ok((status, String::from_utf8(bytes.to_vec())?))
}

fn assert_no_marker_fragment(text: &str, context: &str) {
    for fragment in MARKER.as_bytes().windows(3) {
        let fragment = String::from_utf8_lossy(fragment);
        assert!(
            !text.contains(fragment.as_ref()),
            "{context}: response quotes {fragment}: {text}"
        );
    }
}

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
    for (index, expected) in UPSTREAM_PERMISSION_PATTERNS.iter().enumerate() {
        assert_eq!(patterns[index], json!(expected), "pattern {index}");
    }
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
    for (method, path) in [
        (Method::POST, "/api/auth/permission-patterns"),
        (Method::GET, "/api/auth/permission-patterns"),
        (Method::POST, "/api/auth/roles/admin/permissions"),
        (Method::GET, "/api/auth/roles/admin/permissions"),
        (Method::GET, "/api/auth/roles/admin/permissions/extra"),
    ] {
        let request = Request::builder()
            .extension(crate::connection_metadata::loopback())
            .method(method.clone())
            .uri(path)
            .header(header::HOST, "attacker.example")
            .body(Body::empty())?;
        let response = timeout(Duration::from_secs(30), router.clone().oneshot(request))
            .await
            .map_err(|error| format!("{path}: request timed out: {error}"))??;
        assert_eq!(
            response.status(),
            StatusCode::UNAUTHORIZED,
            "{method} {path}"
        );
        let bytes = to_bytes(response.into_body(), 16 * 1024 * 1024).await?;
        assert_eq!(
            serde_json::from_slice::<Value>(&bytes)?,
            json!({"error": "Authentication required."}),
            "{method} {path}"
        );
    }
    let request = Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method(Method::GET)
        .uri("/api/auth/nope")
        .header(header::HOST, "attacker.example")
        .body(Body::empty())?;
    let response = timeout(Duration::from_secs(30), router.clone().oneshot(request)).await??;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    let bytes = to_bytes(response.into_body(), 16 * 1024 * 1024).await?;
    assert_eq!(
        serde_json::from_slice::<Value>(&bytes)?,
        json!({"error":"Not found"})
    );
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
            assert_eq!(
                location,
                Some("http://localhost/studio?error=sso_not_configured")
            );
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
            "Too small: expected string to have >=1 characters",
        ),
        (
            "/api/auth/credentials/sign-up",
            json!({"email": true, "password": "x"}),
            "email",
            "Invalid input: expected string, received boolean",
        ),
        (
            "/api/auth/credentials/sign-up",
            json!({"email": "nobody@example.test", "password": "x", "name": 42}),
            "name",
            "Invalid input: expected string, received number",
        ),
        (
            "/api/auth/credentials/sign-up",
            json!({"email": "nobody@example.test", "password": "x", "name": null}),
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
            Some(json!({"email": "nobody@example.test", "password": "x", "extra": true})),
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
async fn mounted_credentials_pin_serde_parser_text_as_u4_divergence() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let mut messages = Vec::new();
    for body in ["{", "{\"a\":"] {
        let request = Request::builder()
            .extension(crate::connection_metadata::loopback())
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
    assert_eq!(
        messages,
        [
            "Invalid JSON at line 1 column 1",
            "Invalid JSON at line 1 column 5"
        ]
    );
    Ok(())
}

#[tokio::test]
async fn mounted_credentials_never_quote_the_request_body() -> TestResult {
    let router = databaseless_app();
    let malformed = [
        format!(r#"{{"email":"a@b.co","password":{MARKER}}}"#),
        format!(r#"{{"email":"a@b.co","password":'{MARKER}'}}"#),
        format!(r#"{{"email":"a@b.co","password":"{MARKER}"#),
        format!(r#"{{"email":"a@b.co","password":"{MARKER}""#),
        format!(r#"{{"email":"a@b.co","password":"{MARKER}\q"}}"#),
        format!(r#"{{"email":"a@b.co","password":"{MARKER}\u12G4"}}"#),
        format!("{{\"email\":\"a@b.co\",\"password\":\"{MARKER}\n\"}}"),
        format!(r#"{{"email":"a@b.co","password":"x"{MARKER}}}"#),
        format!(r#"{{"email":"a@b.co","password":"{MARKER}"}} {MARKER}"#),
        format!(r#"{{"email":"a@b.co","password" {MARKER}}}"#),
        format!(r#"{{"email":"a@b.co",{MARKER}:"x"}}"#),
        format!(r#"{{"email":"a@b.co","password":1.{MARKER}}}"#),
        format!(r#"{{"email":"a@b.co","password":["{MARKER}"}}"#),
        format!(r#"{{"email":"a@b.co","password":"{MARKER}",}}"#),
        MARKER.to_owned(),
        format!("email=a@b.co&password={MARKER}"),
    ];
    let invalid_utf8 = [
        br#"{"email":"a@b.co","password":""#.as_slice(),
        MARKER.as_bytes(),
        &[0xFF],
        br#""}"#,
    ]
    .concat();
    let bodies = malformed
        .into_iter()
        .map(String::into_bytes)
        .chain([invalid_utf8]);
    for body in bodies {
        for path in [
            "/api/auth/credentials/sign-in",
            "/api/auth/credentials/sign-up",
        ] {
            let context = format!("{path} {}", String::from_utf8_lossy(&body));
            let (status, text) = post_json_text(&router, path, body.clone()).await?;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{context}: {text}");
            assert_no_marker_fragment(&text, &context);
            let response: Value = serde_json::from_str(&text)?;
            let message = response["issues"][0]["message"]
                .as_str()
                .ok_or("parser message was not a string")?;
            let shape = message.replace(|character: char| character.is_ascii_digit(), "");
            assert_eq!(shape, "Invalid JSON at line  column ", "{context}");
            assert_eq!(
                response,
                json!({
                    "error": "Invalid request body",
                    "issues": [{"field": "body", "message": message}]
                }),
                "{context}"
            );
        }
    }
    Ok(())
}

#[tokio::test]
async fn mounted_credentials_schema_errors_never_quote_values() -> TestResult {
    let router = databaseless_app();
    for body in [
        json!(MARKER),
        json!([MARKER]),
        json!({"email": MARKER, "password": MARKER}),
        json!({"email": "a@b.co", "password": [MARKER]}),
        json!({"email": "a@b.co", "password": {MARKER: MARKER}}),
        json!({"email": {MARKER: 1}, "password": "x", "name": [MARKER]}),
    ] {
        for path in [
            "/api/auth/credentials/sign-in",
            "/api/auth/credentials/sign-up",
        ] {
            let context = format!("{path} {body}");
            let (status, text) = post_json_text(&router, path, serde_json::to_vec(&body)?).await?;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{context}: {text}");
            assert_no_marker_fragment(&text, &context);
        }
    }
    Ok(())
}

#[tokio::test]
async fn mounted_responses_keep_the_upstream_parser_text() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let (status, text) =
        post_json_text(&router, "/api/v1/responses", b"{\"input\":hello}".to_vec()).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{text}");
    let response: Value = serde_json::from_str(&text)?;
    assert_eq!(
        response["issues"][0]["message"],
        json!("Unexpected token 'h', \"{\"input\":hello}\" is not valid JSON")
    );
    Ok(())
}

#[tokio::test]
async fn inner_loopback_gate_precedes_auth_route_matching_g6_d4_u4() -> TestResult {
    for (method, path, expected_status) in [
        (
            Method::POST,
            "/api/auth/permission-patterns",
            StatusCode::UNAUTHORIZED,
        ),
        (
            Method::GET,
            "/api/auth/permission-patterns",
            StatusCode::UNAUTHORIZED,
        ),
        (Method::GET, "/api/auth/nope", StatusCode::NOT_FOUND),
        (
            Method::GET,
            "/api/auth/roles/admin/permissions/extra",
            StatusCode::UNAUTHORIZED,
        ),
    ] {
        let request = Request::builder()
            .extension(crate::connection_metadata::loopback())
            .method(method.clone())
            .uri(path)
            .header(header::HOST, "attacker.example")
            .header(header::ORIGIN, "http://attacker.example")
            .body(Body::empty())?;
        let response = crate::units::auth::unconfigured_auth(request).await;
        assert_eq!(response.status(), expected_status, "{method} {path}");
        let bytes = to_bytes(response.into_body(), 64 * 1024).await?;
        let expected_body = if expected_status == StatusCode::UNAUTHORIZED {
            json!({"error":"unauthorized"})
        } else {
            json!({"error":"Not found"})
        };
        assert_eq!(
            serde_json::from_slice::<Value>(&bytes)?,
            expected_body,
            "{method} {path}"
        );
    }
    for path in [
        "/api/auth/permission-patterns",
        "/api/auth/roles/admin/permissions",
    ] {
        for (host, origin, allowed) in [
            ("localhost", Some("http://localhost"), true),
            ("attacker.example", Some("http://attacker.example"), false),
            ("attacker.example", Some("http://localhost"), false),
            ("localhost", Some("http://attacker.example"), false),
            ("localhost", None, false),
        ] {
            let mut builder = Request::builder()
                .extension(crate::connection_metadata::loopback())
                .method(Method::GET)
                .uri(path)
                .header(header::HOST, host);
            if let Some(origin) = origin {
                builder = builder.header(header::ORIGIN, origin);
            }
            let response =
                crate::units::auth::unconfigured_auth(builder.body(Body::empty())?).await;
            let refused = response.status() == StatusCode::UNAUTHORIZED;
            assert_eq!(refused, !allowed, "{path} {host} {origin:?}");
            if refused {
                let bytes = to_bytes(response.into_body(), 64 * 1024).await?;
                assert_eq!(
                    serde_json::from_slice::<Value>(&bytes)?,
                    json!({"error": "unauthorized"}),
                    "{path} {host} {origin:?}"
                );
            }
        }
    }
    Ok(())
}

#[tokio::test]
async fn mounted_sso_queries_refuse_repeated_keys() -> TestResult {
    let router = databaseless_app();
    for (path, field) in [
        ("/api/auth/sso/callback?code=a&code=b", "code"),
        ("/api/auth/sso/callback?code=a&state=x&state=y", "state"),
        ("/api/auth/sso/callback?error=a&error=b", "error"),
        (
            "/api/auth/sso/callback?error=a&error_description=x&error_description=y",
            "error_description",
        ),
        (
            "/api/auth/sso/login?redirect_uri=/a&redirect_uri=/b",
            "redirect_uri",
        ),
    ] {
        let (status, body) = send(&router, Method::GET, path, None).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{path}: {body}");
        assert_eq!(
            body,
            json!({
                "error": "Invalid query parameters",
                "issues": [{
                    "field": field,
                    "message": "Invalid input: expected string, received array"
                }]
            }),
            "{path}"
        );
    }
    let (status, headers, _) = raw(
        &router,
        Method::GET,
        "/api/auth/sso/callback?code=a&other=x&other=y",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::FOUND);
    assert_eq!(
        headers
            .get(header::LOCATION)
            .and_then(|value| value.to_str().ok()),
        Some("http://localhost/?error=sso_not_configured")
    );
    Ok(())
}

#[tokio::test]
async fn mounted_sso_callback_measures_utf16_units() -> TestResult {
    let router = databaseless_app();
    let emoji = "%F0%9F%98%80";
    for (query, field, limit) in [
        (format!("error={}", emoji.repeat(33)), "error", 64),
        (
            format!("error=a&error_description={}", emoji.repeat(129)),
            "error_description",
            256,
        ),
    ] {
        let path = format!("/api/auth/sso/callback?{query}");
        let (status, body) = send(&router, Method::GET, &path, None).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{field}: {body}");
        assert_eq!(
            body,
            json!({
                "error": "Invalid query parameters",
                "issues": [{
                    "field": field,
                    "message": format!("Too big: expected string to have <={limit} characters")
                }]
            }),
            "{field}"
        );
    }
    let path = format!(
        "/api/auth/sso/callback?error={}&error_description={}",
        emoji.repeat(32),
        emoji.repeat(128)
    );
    let (status, body) = send(&router, Method::GET, &path, None).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        body,
        json!({"error":"access_denied","error_description":"The identity provider rejected the sign-in request."})
    );
    Ok(())
}
