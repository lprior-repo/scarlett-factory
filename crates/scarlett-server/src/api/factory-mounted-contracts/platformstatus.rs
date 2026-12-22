use super::*;

#[tokio::test]
async fn linear_status_reports_disabled_without_upstream_calls() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;

    let (status, linear) = send(&router, Method::GET, "/web/linear/status", None).await?;
    assert_eq!(status, StatusCode::OK, "{linear}");
    assert_eq!(linear["enabled"], false);
    assert_eq!(linear["connected"], false);
    assert_eq!(linear["workspace"], Value::Null);
    assert_eq!(linear["reason"], "missing_config");
    assert_eq!(linear["diagnostics"]["linearAppConfigured"], false);
    assert_eq!(linear["diagnostics"]["factoryAuthEnabled"], true);
    assert_eq!(linear["diagnostics"]["appDbConfigured"], true);

    let (status, _, _) = raw(&router, Method::POST, "/web/linear/status", Some(json!({}))).await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "/web/linear/status");
    Ok(())
}

#[tokio::test]
async fn removed_platform_connect_tools_routes_are_not_found() -> TestResult<()> {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;

    for path in [
        "/web/integrations/platform/connect-tools",
        "/web/integrations/platform/connect-tools/tools",
    ] {
        let (status, _, _) = raw(&router, Method::GET, path, None).await?;
        assert_eq!(status, StatusCode::NOT_FOUND, "{path}");
    }
    Ok(())
}
