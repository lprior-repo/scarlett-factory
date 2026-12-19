use super::*;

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
            "provider":"local"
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
