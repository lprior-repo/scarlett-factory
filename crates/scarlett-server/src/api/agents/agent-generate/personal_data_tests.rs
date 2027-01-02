use super::*;

#[tokio::test]
async fn stored_agent_masks_configured_identifiers_before_provider_call() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    seed(&pool).await?;
    let scope = crate::units::contract::agent_api::stored_scope::test_support::scope();
    sqlx::query(r#"UPDATE scarlett_agent_versions SET "inputProcessors"=$1 WHERE id='ver-stored-native' AND org_id=$2 AND project_id=$3"#)
        .bind(json!([{"type":"step","step":{"id":"redact","providerId":"personal-data-filter","enabledPhases":["processInput"],"config":{"patterns":["[a-z]+@[a-z]+\\.[a-z]+"]}}}]))
        .bind(scope.org_id()).bind(scope.project_id()).execute(&pool).await?;
    let provider = Loopback::start().await?;
    let router = provider.router(router);
    let (status, body) = generate(&router, "stored-native-agent", json!({"messages":"Contact alice@example.com about the order."})).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let requests = provider.requests();
    assert_eq!(requests.len(), 1);
    let sent = requests[0].to_string();
    assert!(sent.contains("[REDACTED]"), "{sent}");
    assert!(sent.contains("about the order"), "{sent}");
    assert!(!sent.contains("alice@example.com"), "{sent}");
    Ok(())
}
