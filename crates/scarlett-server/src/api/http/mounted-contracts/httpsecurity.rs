use super::*;

#[tokio::test]
async fn board_query_requires_same_origin_and_never_dispatches_writes() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let path = "/web/factory/projects";
    let query = || {
        Request::builder()
            .extension(crate::connection_metadata::loopback())
            .method(Method::QUERY)
            .uri(path)
            .header(header::HOST, "localhost:4111")
    };
    let local = || query().header(header::ORIGIN, "http://localhost:4111");
    for (request, status) in [
        (query().body(Body::empty())?, StatusCode::UNAUTHORIZED),
        (
            query()
                .header(header::ORIGIN, "https://foreign.invalid")
                .body(Body::empty())?,
            StatusCode::UNAUTHORIZED,
        ),
        (
            query()
                .header(header::ORIGIN, "http://localhost:4112")
                .body(Body::empty())?,
            StatusCode::UNAUTHORIZED,
        ),
        (
            local()
                .header(header::ORIGIN, "http://localhost:4111")
                .body(Body::empty())?,
            StatusCode::BAD_REQUEST,
        ),
        (
            local()
                .header("sec-fetch-site", "cross-site")
                .body(Body::empty())?,
            StatusCode::BAD_REQUEST,
        ),
        (local().body(Body::from("{}"))?, StatusCode::BAD_REQUEST),
        (
            local()
                .uri("/web/factory/projects/p/boards/work/reset")
                .body(Body::empty())?,
            StatusCode::METHOD_NOT_ALLOWED,
        ),
    ] {
        assert_eq!(router.clone().oneshot(request).await?.status(), status);
    }
    let before = send(&router, Method::GET, path, None).await?;
    assert_eq!(before.0, StatusCode::OK);
    assert_eq!(send(&router, Method::QUERY, path, None).await?, before);
    Ok(())
}

async fn callback_location(router: &Router, host: &str, state: &str) -> TestResult<String> {
    let mut request = Request::builder()
        .extension(crate::connection_metadata::loopback())
        .uri(format!("/api/auth/sso/callback?code=c&state={state}"))
        .header(header::HOST, host);
    if !host.starts_with("localhost") {
        request = request
            .header("x-forwarded-host", "forwarded.example")
            .header("x-forwarded-proto", "https");
    }
    let request = request.body(Body::empty())?;
    let response = router.clone().oneshot(request).await?;
    assert_eq!(response.status(), StatusCode::FOUND);
    Ok(response.headers()[header::LOCATION].to_str()?.to_owned())
}

#[tokio::test]
async fn sso_callback_never_redirects_to_another_site() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    for (host, state, expected) in [
        ("attacker.example", "x%7C%2Fabc", "/abc"),
        ("localhost:4188", "x%7C%2Fabc", "http://localhost:4188/abc"),
        ("attacker.example", "x%7C%2F%2Fevil.example", "/"),
        ("attacker.example", "x%7C%2F%5Cevil.example", "/"),
        ("attacker.example", "x%7C%2F%2509%2Fevil.example", "/"),
        (
            "localhost:4188",
            "x%7C%40evil.example",
            "http://localhost:4188/",
        ),
        (
            "localhost:4188",
            "x%7C.evil.example",
            "http://localhost:4188/",
        ),
        (
            "attacker.example",
            "x%7Chttps%3A%2F%2Fattacker.example%2F",
            "/",
        ),
    ] {
        assert_eq!(
            callback_location(&router, host, state).await?,
            format!("{expected}?error=sso_not_configured"),
            "{host} {state}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn responses_carry_security_headers_and_docs_open_in_a_browser() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx)
        .await?
        .layer(axum::middleware::from_fn(crate::host_gate::host_gate));
    for path in ["/ready", "/api", "/swagger-ui"] {
        let request = Request::builder()
            .extension(crate::connection_metadata::loopback())
            .uri(path)
            .header("origin", "http://localhost")
            .header(header::HOST, "localhost")
            .header(header::ACCEPT, "text/html")
            .body(Body::empty())?;
        let response = router.clone().oneshot(request).await?;
        if path != "/ready" {
            assert_eq!(response.status(), StatusCode::OK, "{path}");
        }
        let headers = response.headers();
        for (name, expected) in [
            ("x-content-type-options", "nosniff"),
            ("referrer-policy", "no-referrer"),
            ("x-frame-options", "DENY"),
        ] {
            assert_eq!(headers[name], expected, "{path} {name}");
        }
        let policies = headers
            .get_all(header::CONTENT_SECURITY_POLICY)
            .iter()
            .collect::<Vec<_>>();
        assert_eq!(policies.len(), 1, "{path}");
        assert!(
            policies[0].to_str()?.contains("frame-ancestors 'none'"),
            "{path}"
        );
    }
    Ok(())
}
