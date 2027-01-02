use super::*;
use crate::units::contract::agent_api::stored_scope::test_support::PROJECT;

#[tokio::test]
async fn context_version_selects_stored_configuration() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    seed(&pool).await?;
    sqlx::query(r#"INSERT INTO scarlett_agent_versions (id,"agentId","versionNumber",name,instructions,model,"createdAt",org_id,project_id) VALUES ('ver-context-selected','stored-native-agent',2,'Selected agent','Use the context revision',$1,now(),$2,$3)"#)
        .bind(json!({"provider":"openai","name":PUBLIC_MODEL})).bind("local").bind(PROJECT).execute(&pool).await?;
    let provider = Loopback::start().await?;
    let router = provider.router(router);
    let (status, response) = generate(&router, "stored-native-agent", json!({
        "requestContext":{"agentVersionId":"ver-context-selected"}
    })).await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{response}");
    assert!(provider.requests().is_empty());
    sqlx::query(r#"UPDATE scarlett_agents SET "activeVersionId"='ver-context-selected' WHERE id='stored-native-agent' AND org_id=$1 AND project_id=$2"#)
        .bind("local").bind(PROJECT).execute(&pool).await?;
    let (status, response) = generate(&router, "stored-native-agent", json!({
        "requestContext":{"agentVersionId":"ver-context-selected"}
    })).await?;
    assert_eq!(status, StatusCode::OK, "{response}");
    assert_eq!(response["text"], ANSWER);
    let requests = provider.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0]["model"], PUBLIC_MODEL);
    assert!(requests[0].to_string().contains("Use the context revision"));
    assert!(!requests[0].to_string().contains(INSTRUCTIONS));
    let other_project = uuid::Uuid::new_v4();
    sqlx::query("INSERT INTO projects (id, org_id, created_by, name, created_at, updated_at) VALUES ($1,$2,'local','Other project',now(),now())")
        .bind(other_project).bind("local").execute(&pool).await?;
    sqlx::query(r#"UPDATE scarlett_agent_versions SET project_id=$1 WHERE id='ver-context-selected' AND org_id=$2 AND project_id=$3"#)
        .bind(other_project).bind("local").bind(PROJECT).execute(&pool).await?;
    let (status, _) = generate(&router, "stored-native-agent", json!({
        "requestContext":{"agentVersionId":"ver-context-selected"}
    })).await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(provider.requests().len(), 1);
    Ok(())
}

#[tokio::test]
async fn stored_context_is_checked_before_dispatch() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    seed(&pool).await?;
    let schema = json!({
        "type":"object", "required":["region","priority"],
        "properties":{"region":{"type":"string"},"priority":{"type":"integer"}}
    });
    sqlx::query(r#"UPDATE scarlett_agent_versions SET "requestContextSchema"=$1
        WHERE id='ver-stored-native' AND org_id=$2 AND project_id=$3"#)
        .bind(schema)
        .bind("local")
        .bind(PROJECT)
        .execute(&pool)
        .await?;
    let provider = Loopback::start().await?;
    let router = provider.router(router);
    let agent = "stored-native-agent";
    let (status, missing_prepare) = send(
        &router, Method::POST, "/api/agents/stored-native-agent/prepare",
        Some(json!({"messages":PROMPT})),
    ).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(missing_prepare["issues"][0]["field"], "requestContext.region");
    let (status, invalid_prepare) = send(
        &router, Method::POST, "/api/agents/stored-native-agent/prepare",
        Some(json!({"messages":PROMPT,"requestContext":{"region":"eu","priority":false}})),
    ).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(invalid_prepare["issues"][0]["field"], "requestContext.priority");
    let (status, missing) = generate(&router, agent, json!({})).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(missing["issues"], json!([
        {"field":"requestContext.region","message":"is required"},
        {"field":"requestContext.priority","message":"is required"}
    ]));
    let (status, invalid) = send(
        &router,
        Method::POST,
        "/api/agents/stored-native-agent/stream",
        Some(json!({"messages":PROMPT,"requestContext":{"region":"eu","priority":"high"}})),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(invalid["issues"], json!([
        {"field":"requestContext.priority","message":"expected integer, received string"}
    ]));
    assert!(provider.requests().is_empty());
    let (status, valid) = generate(
        &router,
        agent,
        json!({"requestContext":{"region":"eu","priority":2}}),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{valid}");
    assert_eq!(valid["text"], ANSWER);
    assert_eq!(provider.requests().len(), 1);
    Ok(())
}
