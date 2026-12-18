use super::*;
use axum::body::{Body, to_bytes};
use axum::http::{Request, header};

#[tokio::test]
async fn health_and_readiness_return_json_contracts() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;

    let (status, headers, health) = raw(&router, Method::GET, "/health", None).await?;
    assert_eq!(status, StatusCode::OK, "{health:?}");
    assert_eq!(headers[header::CONTENT_TYPE], "application/json");
    assert_eq!(
        serde_json::from_slice::<Value>(&health)?,
        json!({"success":true})
    );

    let (status, headers, ready) = raw(&router, Method::GET, "/ready", None).await?;
    assert_eq!(status, StatusCode::OK, "{ready:?}");
    assert_eq!(headers[header::CONTENT_TYPE], "application/json");
    assert_eq!(
        serde_json::from_slice::<Value>(&ready)?,
        json!({"status":"ready"})
    );
    Ok(())
}

#[tokio::test]
async fn health_reflects_origin_in_cors_headers() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let request = Request::builder()
        .method(Method::GET)
        .uri("/health")
        .header(header::HOST, "localhost")
        .header(header::ORIGIN, "http://localhost:5173")
        .body(Body::empty())?;
    let response = router.clone().oneshot(request).await?;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response.headers()[header::ACCESS_CONTROL_ALLOW_ORIGIN],
        "http://localhost:5173"
    );
    assert_eq!(response.headers()[header::VARY], "Origin");
    assert_eq!(response.headers()[header::CONTENT_TYPE], "application/json");
    let body = to_bytes(response.into_body(), 1024).await?;
    assert_eq!(
        serde_json::from_slice::<Value>(&body)?,
        json!({"success":true})
    );
    Ok(())
}

#[tokio::test]
async fn verification_reports_disabled_service_without_starting_review() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let expected = json!({
        "enabled": false,
        "running": false,
        "certificate": null,
        "error": null
    });

    let (status, headers, body) = raw(&router, Method::GET, "/web/verification", None).await?;
    assert_eq!(status, StatusCode::OK, "{body:?}");
    assert_eq!(headers[header::CONTENT_TYPE], "application/json");
    assert_eq!(serde_json::from_slice::<Value>(&body)?, expected);

    let (status, headers, body) =
        raw(&router, Method::POST, "/web/verification/review", None).await?;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body:?}");
    assert_eq!(headers[header::CONTENT_TYPE], "application/json");
    assert_eq!(serde_json::from_slice::<Value>(&body)?, expected);

    let (status, headers, body) = raw(&router, Method::GET, "/web/verification", None).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers[header::CONTENT_TYPE], "application/json");
    assert_eq!(serde_json::from_slice::<Value>(&body)?, expected);
    Ok(())
}

#[tokio::test]
async fn local_auth_me_returns_local_user_identity() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;

    let (status, headers, user) = raw(&router, Method::GET, "/auth/me", None).await?;
    assert_eq!(status, StatusCode::OK, "{user:?}");
    assert_eq!(headers[header::CONTENT_TYPE], "application/json");
    assert_eq!(
        serde_json::from_slice::<Value>(&user)?,
        json!({
            "authenticated": true,
            "telemetryEnabled": false,
            "user": {
                "userId": "local",
                "name": "Local user",
                "organizationId": "local"
            },
            "provider": "local"
        })
    );
    Ok(())
}

#[tokio::test]
async fn missing_mcp_server_transport_suffix_returns_structured_not_found() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;

    let (status, headers, body) =
        raw(&router, Method::GET, "/api/mcp/no-such-server/mcp", None).await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body:?}");
    assert_eq!(headers[header::CONTENT_TYPE], "application/json");
    assert_eq!(
        serde_json::from_slice::<Value>(&body)?,
        json!({"error":"MCP server 'no-such-server' not found"})
    );
    Ok(())
}
