use super::*;

async fn load_file_agents(pool: &PgPool, path: &std::path::Path) -> Result<(), Box<dyn Error>> {
    crate::units::stored_agents::file_agents::load(pool, path)
        .await
        .map_err(|error| -> Box<dyn Error> { error })
}

#[tokio::test]
async fn file_agent_is_validated_imported_and_used_by_generation() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    let directory = tempfile::tempdir()?;
    let scope = crate::units::contract::agent_api::stored_scope::StoredScope::new("local", crate::units::contract::agent_api::stored_scope::test_support::PROJECT, "local");
    let definition = json!({"organizationId":scope.org_id(),"projectId":scope.project_id(),"userId":scope.user_id(),"agent":{"id":"file-agent","name":"File Agent","instructions":"Use the file instruction.","model":{"provider":"openai","name":MODEL}}});
    tokio::fs::write(directory.path().join("agent.json"), serde_json::to_vec(&definition)?).await?;
    load_file_agents(&pool, directory.path()).await?;
    load_file_agents(&pool, directory.path()).await?;
    let provider = Loopback::start().await?;
    let router = provider.router(router);
    let (status, body) = generate(&router, "file-agent", Value::Null).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(provider.requests().first().ok_or("missing provider request")?.to_string().contains("Use the file instruction."));
    Ok(())
}

#[tokio::test]
async fn file_agent_memory_controls_prepared_conversation() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    let directory = tempfile::tempdir()?;
    let scope = crate::units::contract::agent_api::stored_scope::StoredScope::new("local", crate::units::contract::agent_api::stored_scope::test_support::PROJECT, "local");
    let definition = json!({"organizationId":scope.org_id(),"projectId":scope.project_id(),"userId":scope.user_id(),"agent":{"id":"file-memory","name":"File Memory","instructions":"Answer.","model":{"provider":"openai","name":"o4-mini"},"memory":{"options":{"readOnly":true,"lastMessages":4}}}});
    tokio::fs::write(directory.path().join("memory.json"), serde_json::to_vec(&definition)?).await?;
    load_file_agents(&pool, directory.path()).await?;
    let (status, prepared) = send(&router, Method::POST, "/api/agents/file-memory/prepare", Some(json!({"messages":"Hello"}))).await?;
    assert_eq!(status, StatusCode::OK, "{prepared}");
    assert_eq!(prepared["workflowInput"]["state"]["memoryConfig"], json!({"readOnly":true,"lastMessages":4}));
    Ok(())
}

#[tokio::test]
async fn file_agent_processor_transforms_generation_input() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    let directory = tempfile::tempdir()?;
    let scope = crate::units::contract::agent_api::stored_scope::StoredScope::new("local", crate::units::contract::agent_api::stored_scope::test_support::PROJECT, "local");
    let definition = json!({"organizationId":scope.org_id(),"projectId":scope.project_id(),"userId":scope.user_id(),"agent":{"id":"file-processor","name":"File Processor","instructions":"Answer.","model":{"provider":"openai","name":MODEL},"inputProcessors":{"steps":[{"type":"step","step":{"id":"redact","providerId":"personal-data-filter","enabledPhases":["processInput"],"config":{"patterns":["secret"]}}}]}}});
    tokio::fs::write(directory.path().join("processor.json"), serde_json::to_vec(&definition)?).await?;
    load_file_agents(&pool, directory.path()).await?;
    let provider = Loopback::start().await?;
    let router = provider.router(router);
    let (status, body) = generate(&router, "file-processor", json!({"messages":"hide secret"})).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let requests = provider.requests();
    let wire = requests.first().ok_or("missing provider request")?.to_string();
    assert!(wire.contains("hide [REDACTED]"));
    assert!(!wire.contains("hide secret"));
    Ok(())
}

#[tokio::test]
async fn file_agent_exposes_assigned_tool_to_model() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    let directory = tempfile::tempdir()?;
    let scope = crate::units::contract::agent_api::stored_scope::StoredScope::new("local", crate::units::contract::agent_api::stored_scope::test_support::PROJECT, "local");
    let definition = json!({"organizationId":scope.org_id(),"projectId":scope.project_id(),"userId":scope.user_id(),"agent":{"id":"file-tools","name":"File Tools","instructions":"Answer.","model":{"provider":"openai","name":MODEL},"tools":{(LIST_TOOL):{"id":LIST_TOOL,"description":"Find agents","inputSchema":"{\"type\":\"object\",\"properties\":{}}"}}}});
    tokio::fs::write(directory.path().join("tools.json"), serde_json::to_vec(&definition)?).await?;
    load_file_agents(&pool, directory.path()).await?;
    let provider = Loopback::start().await?;
    let router = provider.router(router);
    let (status, body) = generate(&router, "file-tools", Value::Null).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let requests = provider.requests();
    let tools = requests.first().and_then(|request| request["tools"].as_array()).ok_or("missing tools")?;
    assert!(tools.iter().any(|tool| tool["name"] == LIST_TOOL));
    Ok(())
}

#[tokio::test]
async fn file_agent_resolves_assigned_skill_in_generation() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    seed(&pool).await?;
    let directory = tempfile::tempdir()?;
    let scope = crate::units::contract::agent_api::stored_scope::StoredScope::new("local", crate::units::contract::agent_api::stored_scope::test_support::PROJECT, "local");
    sqlx::query(r#"INSERT INTO scarlett_skills (id,status,"activeVersionId","authorId",visibility,"createdAt","updatedAt",org_id,project_id) VALUES ('file-skill','published','file-skill-v1',$1,'private',now(),now(),$2,$3)"#)
        .bind(scope.user_id()).bind(scope.org_id()).bind(scope.project_id()).execute(&pool).await?;
    sqlx::query(r#"INSERT INTO scarlett_skill_versions (id,"skillId","versionNumber",name,description,instructions,tree,"createdAt",org_id,project_id) VALUES ('file-skill-v1','file-skill',1,'File Skill','Example','Use the file skill instruction.',$1,now(),$2,$3)"#)
        .bind(json!({"entries":{"SKILL.md":{}}})).bind(scope.org_id()).bind(scope.project_id()).execute(&pool).await?;
    let definition = json!({"organizationId":scope.org_id(),"projectId":scope.project_id(),"userId":scope.user_id(),"agent":{"id":"file-skills","name":"File Skills","instructions":"Answer.","model":{"provider":"openai","name":MODEL},"skills":{"file-skill":{"strategy":"latest"}}}});
    tokio::fs::write(directory.path().join("skills.json"), serde_json::to_vec(&definition)?).await?;
    load_file_agents(&pool, directory.path()).await?;
    let provider = Loopback::start().await?;
    let router = provider.router(router);
    let (status, body) = generate(&router, "file-skills", Value::Null).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(provider.requests().first().ok_or("missing request")?.to_string().contains("Use the file skill instruction."));
    Ok(())
}

#[tokio::test]
async fn file_agent_rejects_invalid_create_configuration() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (_, pool) = fixture(&db).await?;
    let directory = tempfile::tempdir()?;
    let scope = crate::units::contract::agent_api::stored_scope::StoredScope::new("local", crate::units::contract::agent_api::stored_scope::test_support::PROJECT, "local");
    let definition = json!({"organizationId":scope.org_id(),"projectId":scope.project_id(),"userId":scope.user_id(),"agent":{"id":"invalid-file-agent","name":false}});
    tokio::fs::write(directory.path().join("invalid.json"), serde_json::to_vec(&definition)?).await?;
    assert!(crate::units::stored_agents::file_agents::load(&pool, directory.path()).await.is_err());
    Ok(())
}
