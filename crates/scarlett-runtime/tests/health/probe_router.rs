use axum::{
    body::{Body, to_bytes},
    http::{Method, Request, StatusCode, header},
};
use scarlett_runtime::health::{install_probe_router, probe_router};
use tower::ServiceExt;

#[tokio::test]
async fn probe_router_serves_only_the_health_probe() -> Result<(), Box<dyn std::error::Error>> {
    for (method, uri, expected, body) in [
        (
            Method::GET,
            "/health",
            StatusCode::OK,
            r#"{"success":true,"status":"ok","mode":"normal"}"#,
        ),
        (Method::HEAD, "/health", StatusCode::OK, ""),
        (
            Method::OPTIONS,
            "/health",
            StatusCode::METHOD_NOT_ALLOWED,
            "",
        ),
        (Method::POST, "/health", StatusCode::METHOD_NOT_ALLOWED, ""),
        (Method::GET, "/missing", StatusCode::NOT_FOUND, ""),
    ] {
        let req = Request::builder()
            .method(method)
            .uri(uri)
            .header(header::ORIGIN, "https://example.test")
            .body(Body::empty())?;
        let response = probe_router().oneshot(req).await?;
        assert_eq!(response.status(), expected);
        assert!(
            !response
                .headers()
                .contains_key(header::ACCESS_CONTROL_ALLOW_ORIGIN)
        );
        if expected == StatusCode::OK {
            assert_eq!(
                response
                    .headers()
                    .get(header::CONTENT_TYPE)
                    .and_then(|v| v.to_str().ok()),
                Some("application/json")
            );
        }
        assert_eq!(
            to_bytes(response.into_body(), 64).await?.as_ref(),
            body.as_bytes()
        );
    }
    Ok(())
}

#[tokio::test]
async fn install_probe_reports_install_mode() -> Result<(), Box<dyn std::error::Error>> {
    let request = Request::builder()
        .method(Method::GET)
        .uri("/health")
        .body(Body::empty())?;
    let response = install_probe_router().oneshot(request).await?;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        to_bytes(response.into_body(), 64).await?.as_ref(),
        br#"{"success":true,"status":"ok","mode":"install"}"#
    );
    Ok(())
}
