use super::*;

#[tokio::test]
async fn configured_browser_is_offered_only_to_authorized_stored_agents() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    seed(&pool).await?;
    let scope = crate::units::contract::agent_api::stored_scope::StoredScope::new("local", crate::units::contract::agent_api::stored_scope::test_support::PROJECT, "local");
    sqlx::query(r#"UPDATE scarlett_agent_versions SET browser=$1 WHERE id IN ('ver-stored-native','ver-stored-foreign') AND org_id=$2 AND project_id=$3"#)
        .bind(json!({"enabled":true})).bind(scope.org_id()).bind(scope.project_id()).execute(&pool).await?;
    let runtime = crate::units::browser::Runtime::configured(&json!({"enabled":true,"headless":true})).ok_or("browser runtime unavailable")?;
    let model = Loopback::start().await?;
    let router = model.router(router.layer(Extension(runtime)));
    let (status, body) = generate(&router, "stored-native-agent", Value::Null).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let requests = model.requests();
    let wire = requests.first().ok_or("missing provider request")?.to_string();
    assert!(wire.contains("browser_goto"), "{wire}");
    let (status, _) = send(&router, Method::GET, "/api/agents/stored-native-agent/browser/session?threadId=thread", None).await?;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = send(&router, Method::GET, "/api/agents/stored-foreign-agent/browser/session?threadId=thread", None).await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = send(&router, Method::GET, "/api/agents/stored-public-agent/browser/session?threadId=thread", None).await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    Ok(())
}
