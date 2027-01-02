use super::*;
use crate::units::contract::agent_api::stored_scope::test_support::PROJECT;

#[tokio::test]
async fn preparation_preserves_tool_metadata_and_nested_schema() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    seed(&pool).await?;
    let schema = json!({"type":"object","properties":{
        "tasks":{"type":"array","items":{"type":"object","properties":{
            "content":{"type":"string"},"priority":{"type":"integer"}
        },"required":["content","priority"]}}
    },"required":["tasks"]});
    let suspend_schema = json!({"type":"object","properties":{"question":{"type":"string"}},"required":["question"]});
    let resume_schema = json!({"type":"object","properties":{"answer":{"type":"array","items":{"type":"integer"}}},"required":["answer"]});
    let tools = json!({"tasks":{"id":"catalog_lookup","description":"Save tasks",
        "requireApproval":true,"inputSchema":json!({"json":schema}).to_string(),
        "suspendSchema":suspend_schema,"resumeSchema":resume_schema}});
    sqlx::query("UPDATE scarlett_agent_versions SET tools=$1 WHERE id='ver-stored-native' AND org_id=$2 AND project_id=$3")
        .bind(tools)
        .bind("local")
        .bind(PROJECT)
        .execute(&pool).await?;
    let provider = Loopback::start().await?;
    let router = provider.router(router);
    let (status, prepared) = send(&router, Method::POST,
        "/api/agents/stored-native-agent/prepare", Some(json!({"messages":PROMPT}))).await?;
    assert_eq!(status, StatusCode::OK, "{prepared}");
    let prepared_tool = &prepared["workflowInput"]["toolsMetadata"][0];
    assert_eq!(prepared_tool["name"], "catalog_lookup");
    assert_eq!(prepared_tool["description"], "Save tasks");
    assert_eq!(prepared_tool["requireApproval"], true);
    assert_eq!(prepared_tool["suspendSchema"], suspend_schema);
    assert_eq!(prepared_tool["resumeSchema"], resume_schema);
    assert_eq!(prepared_tool["parameters"]["properties"], schema["properties"]);
    assert_eq!(prepared_tool["parameters"]["required"], schema["required"]);
    let (status, result) = generate(&router, "stored-native-agent", json!({})).await?;
    assert_eq!(status, StatusCode::OK, "{result}");
    let requests = provider.requests();
    let tool = &requests.first().ok_or("missing provider request")?["tools"][0];
    assert_eq!(tool["name"], prepared_tool["name"]);
    assert_eq!(tool["description"], prepared_tool["description"]);
    assert!(tool.get("suspendSchema").is_none());
    assert!(tool.get("resumeSchema").is_none());
    assert_eq!(tool["parameters"]["properties"], schema["properties"]);
    assert_eq!(tool["parameters"]["required"], schema["required"]);
    let invalid = json!({"tasks":{"id":"catalog_lookup","description":"Save tasks",
        "inputSchema":json!({"json":{"type":"string"}}).to_string()}});
    sqlx::query("UPDATE scarlett_agent_versions SET tools=$1 WHERE id='ver-stored-native' AND org_id=$2 AND project_id=$3")
        .bind(invalid).bind("local").bind(PROJECT).execute(&pool).await?;
    let (status, _) = send(&router, Method::POST,
        "/api/agents/stored-native-agent/prepare", Some(json!({"messages":PROMPT}))).await?;
    assert!(!status.is_success());
    let (status, _) = generate(&router, "stored-native-agent", json!({})).await?;
    assert!(!status.is_success());
    assert_eq!(provider.requests().len(), 1);
    Ok(())
}

#[tokio::test]
async fn preparation_propagates_memory_thread_and_resource() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    seed(&pool).await?;
    sqlx::query(r#"UPDATE scarlett_agent_versions SET tools=$1 WHERE id='ver-stored-native' AND org_id=$2 AND project_id=$3"#)
        .bind(json!({"meeting-lookup": {
            "id": "meeting-lookup",
            "description": "Look up meetings.",
            "inputSchema": json!({"json":{"type":"object","properties":{}}}).to_string()
        }}))
        .bind("local")
        .bind(PROJECT)
        .execute(&pool).await?;
    let (status, response) = send(
        &router,
        Method::POST,
        "/api/agents/stored-native-agent/prepare",
        Some(json!({"messages": PROMPT, "memory": {"thread": "thread-prepared", "resource": "resource-prepared"}})),
    ).await?;
    assert_eq!(status, StatusCode::OK, "{response}");
    assert_eq!(
        response["workflowInput"]["state"]["threadId"],
        "thread-prepared"
    );
    assert_eq!(
        response["workflowInput"]["state"]["resourceId"],
        "resource-prepared"
    );
    assert_eq!(response["workflowInput"]["toolsMetadata"], json!([{
        "type":"function", "name":"meeting-lookup", "description":"Look up meetings.",
        "parameters":{"type":"object", "properties":{}, "required":[], "$schema":"http://json-schema.org/draft-07/schema#"},
        "strict":false
    }]));
    Ok(())
}

#[tokio::test]
async fn preparation_preserves_thread_metadata_and_context() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    seed(&pool).await?;
    let metadata = json!({"topic":"planning","labels":["priority", "shared"]});
    let context = json!({"region":"west","settings":{"enabled":true,"limits":[2, 5]}});
    let (status, response) = send(
        &router,
        Method::POST,
        "/api/agents/stored-native-agent/prepare",
        Some(json!({"messages":PROMPT,"memory":{"thread":{"id":"thread-metadata","metadata":metadata},"resource":"resource-metadata"},"requestContext":context})),
    ).await?;
    assert_eq!(status, StatusCode::OK, "{response}");
    assert_eq!(response["workflowInput"]["state"]["threadId"], "thread-metadata");
    assert_eq!(response["workflowInput"]["state"]["resourceId"], "resource-metadata");
    assert_eq!(response["workflowInput"]["state"]["threadMetadata"], metadata);
    assert_eq!(response["workflowInput"]["requestContext"], json!({"region":"west","settings":{"enabled":true,"limits":[2,5]},"scarlett__scopes":[]}));
    Ok(())
}

#[tokio::test]
async fn preparation_omits_auth_token_from_context_snapshot() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    seed(&pool).await?;
    let (status, response) = send(&router, Method::POST,
        "/api/agents/stored-native-agent/prepare", Some(json!({
            "messages":PROMPT,
            "requestContext":{"region":"west","scarlett__authToken":"synthetic-secret","scarlett__scopes":["admin"]}
        }))).await?;
    assert_eq!(status, StatusCode::OK, "{response}");
    assert_eq!(response["workflowInput"]["requestContext"], json!({"region":"west","scarlett__scopes":[]}));
    assert!(!response["workflowInput"].to_string().contains("synthetic-secret"));
    Ok(())
}

#[tokio::test]
async fn preparation_accepts_request_context_option() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    seed(&pool).await?;
    let (status, response) = send(&router, Method::POST,
        "/api/agents/stored-native-agent/prepare", Some(json!({
            "messages":PROMPT,"requestContext":{"region":"east"}
        }))).await?;
    assert_eq!(status, StatusCode::OK, "{response}");
    assert_eq!(response["workflowInput"]["requestContext"], json!({"region":"east","scarlett__scopes":[]}));
    assert!(response["workflowInput"]["state"]["threadId"].is_null());
    Ok(())
}

#[tokio::test]
async fn preparation_uses_nested_context_in_instructions() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    seed(&pool).await?;
    sqlx::query("UPDATE scarlett_agent_versions SET instructions=$1 WHERE id='ver-stored-native' AND org_id=$2 AND project_id=$3")
        .bind(json!([{"type":"prompt_block","content":"Serve {{customer.name}} in {{customer.region}}."}]))
        .bind("local").bind(PROJECT).execute(&pool).await?;
    let (status, response) = send(&router, Method::POST, "/api/agents/stored-native-agent/prepare", Some(json!({
        "messages":PROMPT,"requestContext":{"customer":{"name":"Ada","region":"west"}}
    }))).await?;
    assert_eq!(status, StatusCode::OK, "{response}");
    assert_eq!(response["workflowInput"]["messageListState"]["instructions"], json!(["Serve Ada in west."]));
    assert_eq!(response["workflowInput"]["requestContext"]["customer"], json!({"name":"Ada","region":"west"}));
    Ok(())
}

#[tokio::test]
async fn preparation_uses_context_with_memory_scope() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    seed(&pool).await?;
    sqlx::query("UPDATE scarlett_agent_versions SET instructions=$1 WHERE id='ver-stored-native' AND org_id=$2 AND project_id=$3")
        .bind(json!([{"type":"prompt_block","content":"Region {{region}}."}]))
        .bind("local").bind(PROJECT).execute(&pool).await?;
    let (status, response) = send(&router, Method::POST, "/api/agents/stored-native-agent/prepare", Some(json!({
        "messages":PROMPT,"requestContext":{"region":"north"},"memory":{"thread":"context-thread","resource":"context-resource"}
    }))).await?;
    assert_eq!(status, StatusCode::OK, "{response}");
    assert_eq!(response["workflowInput"]["messageListState"]["instructions"], json!(["Region north."]));
    assert_eq!(response["workflowInput"]["state"]["threadId"], "context-thread");
    assert_eq!(response["workflowInput"]["state"]["resourceId"], "context-resource");
    Ok(())
}

#[tokio::test]
async fn preparation_selects_context_version_model() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    seed(&pool).await?;
    sqlx::query(r#"INSERT INTO scarlett_agent_versions (id,"agentId","versionNumber",name,instructions,model,"createdAt",org_id,project_id) VALUES ('ver-prepared-context','stored-native-agent',2,'Selected agent','Selected revision',$1,now(),$2,$3)"#)
        .bind(json!({"provider":"openai","name":PUBLIC_MODEL}))
        .bind("local")
        .bind(PROJECT)
        .execute(&pool).await?;
    sqlx::query(r#"UPDATE scarlett_agents SET "activeVersionId"='ver-prepared-context' WHERE id='stored-native-agent' AND org_id=$1 AND project_id=$2"#)
        .bind("local").bind(PROJECT).execute(&pool).await?;
    let (status, response) = send(
        &router,
        Method::POST,
        "/api/agents/stored-native-agent/prepare",
        Some(json!({"messages": PROMPT, "requestContext": {"agentVersionId": "ver-prepared-context"}})),
    ).await?;
    assert_eq!(status, StatusCode::OK, "{response}");
    assert_eq!(
        response["workflowInput"]["modelConfig"],
        json!({"provider":"openai","modelId":PUBLIC_MODEL})
    );
    assert_eq!(response["workflowInput"]["messageListState"]["instructions"], json!(["Selected revision"]));
    Ok(())
}
