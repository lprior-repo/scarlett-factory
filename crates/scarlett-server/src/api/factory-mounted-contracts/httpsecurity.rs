use super::*;

async fn callback_location(router: &Router, host: &str, state: &str) -> TestResult<String> {
    let request = Request::builder()
        .uri(format!("/api/auth/sso/callback?code=c&state={state}"))
        .header(header::HOST, host)
        .header("x-forwarded-host", "forwarded.example")
        .header("x-forwarded-proto", "https")
        .body(Body::empty())?;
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
async fn agent_card_urls_never_use_an_untrusted_host() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let request = Request::builder()
        .uri("/api/.well-known/code-agent/agent-card.json")
        .header(header::HOST, "attacker.example")
        .header("x-forwarded-host", "forwarded.example")
        .body(Body::empty())?;
    let response = router.oneshot(request).await?;
    let body = to_bytes(response.into_body(), 65_536).await?;
    let text = std::str::from_utf8(&body)?;
    assert!(!text.contains("attacker.example"), "{text}");
    assert!(!text.contains("forwarded.example"), "{text}");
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
            .uri(path)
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
