use super::*;
use crate::units::contract::agent_api::stored_scope::test_support::{ORG, PROJECT};

#[tokio::test]
async fn tool_approval_blocks_later_batch_calls() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    seed(&pool).await?;
    let schema = json!({"json":{"type":"object","properties":{}}}).to_string();
    sqlx::query("UPDATE scarlett_agent_versions SET tools=$1 WHERE id='ver-stored-native' AND org_id=$2 AND project_id=$3")
        .bind(json!({
            "agents":{"id":LIST_TOOL,"description":"Find agents","inputSchema":schema,"requireApproval":true},
            "tools":{"id":"list-available-tools","description":"Find tools","inputSchema":schema}
        }))
        .bind(ORG).bind(PROJECT).execute(&pool).await?;
    let provider = Loopback::start().await?;
    let router = provider.router(router);
    let run_id = format!("batch-mixed-{}", uuid::Uuid::new_v4());
    let (status, suspended) = generate(&router, "stored-native-agent", json!({"messages":REQUEST_BATCH,"runId":run_id})).await?;
    assert_eq!(status, StatusCode::OK, "{suspended}");
    assert_eq!(suspended["finishReason"], "suspended");
    assert_eq!(suspended["suspendPayload"]["requireToolApproval"]["toolCallId"], "call_fixture");
    assert_eq!(suspended["toolResults"], json!([]));
    assert_eq!(provider.requests().len(), 1);
    let (status, completed) = send(&router, Method::POST,
        "/api/agents/stored-native-agent/approve-tool-call-generate",
        Some(json!({"runId":run_id,"toolCallId":"call_fixture"}))).await?;
    assert_eq!(status, StatusCode::OK, "{completed}");
    assert_eq!(completed["text"], ANSWER);
    let requests = provider.requests();
    assert_eq!(requests.len(), 2);
    let outputs: Vec<_> = requests[1]["input"].as_array().ok_or("missing continuation input")?
        .iter().filter(|item| item["type"] == "function_call_output").collect();
    assert_eq!(outputs.len(), 2);
    assert_eq!(outputs[0]["call_id"], "call_fixture");
    assert_eq!(outputs[1]["call_id"], "call_later");
    let first: Value = serde_json::from_str(outputs[0]["output"].as_str().ok_or("missing first output")?)?;
    let second: Value = serde_json::from_str(outputs[1]["output"].as_str().ok_or("missing second output")?)?;
    assert!(first["agents"].is_array(), "{first}");
    assert!(second["tools"].is_array(), "{second}");
    Ok(())
}

#[tokio::test]
async fn global_approval_blocks_the_entire_batch_until_all_decisions() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    seed(&pool).await?;
    let schema = json!({"json":{"type":"object","properties":{}}}).to_string();
    sqlx::query(r#"UPDATE scarlett_agent_versions SET tools=$1, "defaultOptions"=$2 WHERE id='ver-stored-native' AND org_id=$3 AND project_id=$4"#)
        .bind(json!({
            "agents":{"id":LIST_TOOL,"description":"Find agents","inputSchema":schema},
            "tools":{"id":"list-available-tools","description":"Find tools","inputSchema":schema}
        }))
        .bind(json!({"requireToolApproval":true}))
        .bind(ORG)
        .bind(PROJECT)
        .execute(&pool).await?;
    let provider = Loopback::start().await?;
    let router = provider.router(router);
    let run_id = format!("batch-{}", uuid::Uuid::new_v4());
    let (status, first) = generate(&router, "stored-native-agent", json!({"messages":REQUEST_BATCH,"runId":run_id})).await?;
    assert_eq!(status, StatusCode::OK, "{first}");
    assert_eq!(first["finishReason"], "suspended");
    assert_eq!(first["suspendPayload"]["requireToolApproval"]["toolCallId"], "call_fixture");
    assert_eq!(provider.requests().len(), 1);
    assert_eq!(first["toolResults"], json!([]));
    let (status, second) = send(&router, Method::POST,
        "/api/agents/stored-native-agent/approve-tool-call-generate",
        Some(json!({"runId":run_id,"toolCallId":"call_fixture"}))).await?;
    assert_eq!(status, StatusCode::OK, "{second}");
    assert_eq!(second["finishReason"], "suspended");
    assert_eq!(second["suspendPayload"]["requireToolApproval"]["toolCallId"], "call_later");
    assert_eq!(provider.requests().len(), 1);
    assert_eq!(second["toolResults"], json!([]));
    let (status, completed) = send(&router, Method::POST,
        "/api/agents/stored-native-agent/approve-tool-call-generate",
        Some(json!({"runId":run_id,"toolCallId":"call_later"}))).await?;
    assert_eq!(status, StatusCode::OK, "{completed}");
    assert_eq!(completed["text"], ANSWER);
    let requests = provider.requests();
    assert_eq!(requests.len(), 2);
    let outputs: Vec<_> = requests[1]["input"].as_array().ok_or("missing continuation input")?
        .iter().filter(|item| item["type"] == "function_call_output").collect();
    assert_eq!(outputs.len(), 2);
    assert_eq!(outputs[0]["call_id"], "call_fixture");
    assert_eq!(outputs[1]["call_id"], "call_later");
    let first: Value = serde_json::from_str(outputs[0]["output"].as_str().ok_or("missing first output")?)?;
    let second: Value = serde_json::from_str(outputs[1]["output"].as_str().ok_or("missing second output")?)?;
    assert!(first["agents"].is_array(), "{first}");
    assert!(second["tools"].is_array(), "{second}");
    Ok(())
}
