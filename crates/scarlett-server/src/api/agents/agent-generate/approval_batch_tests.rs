use super::*;
use crate::units::contract::agent_api::stored_scope::test_support::PROJECT;

pub(super) fn decision(run_id: &str, suspension: &Value) -> Value {
    let call = &suspension["suspendPayload"]["requireToolApproval"];
    json!({"runId":run_id,"toolCallId":call["toolCallId"],"approvalBinding":call["approvalBinding"]})
}

const APPROVE: &str = "/api/agents/stored-native-agent/approve-tool-call-generate";

async fn two_round_agent(pool: &PgPool, first_protected: bool) -> Result<(), sqlx::Error> {
    let schema = json!({"json":{"type":"object","properties":{"limit":{"type":"integer"}}}}).to_string();
    sqlx::query("UPDATE scarlett_agent_versions SET tools=$1 WHERE id='ver-stored-native' AND org_id=$2 AND project_id=$3")
        .bind(json!({
            "agents":{"id":LIST_TOOL,"description":"Find agents","inputSchema":schema,"requireApproval":first_protected},
            "tools":{"id":"list-available-tools","description":"Find tools","inputSchema":schema,"requireApproval":true}
        })).bind("local").bind(PROJECT).execute(pool).await?;
    Ok(())
}

#[tokio::test]
async fn retried_decision_cannot_authorize_a_later_call_with_the_same_id() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    seed(&pool).await?;
    two_round_agent(&pool, true).await?;
    let provider = Loopback::start().await?;
    let router = provider.router(router);
    let run_id = format!("reused-{}", uuid::Uuid::new_v4());
    let (status, initial) = generate(&router, "stored-native-agent", json!({"messages":REQUEST_REUSE,"runId":run_id})).await?;
    assert_eq!(status, StatusCode::OK, "{initial}");
    assert_eq!(initial["finishReason"], "suspended");
    let first = decision(&run_id, &initial);
    let (status, later) = send(&router, Method::POST, APPROVE, Some(first.clone())).await?;
    assert_eq!(status, StatusCode::OK, "{later}");
    assert_eq!(later["finishReason"], "suspended");
    let second = decision(&run_id, &later);
    assert_eq!(first["toolCallId"], second["toolCallId"]);
    assert_ne!(first["approvalBinding"], second["approvalBinding"]);
    let (status, rejected) = send(&router, Method::POST, APPROVE, Some(first)).await?;
    assert_eq!(status, StatusCode::CONFLICT, "{rejected}");
    assert_eq!(provider.requests().len(), 2);
    let snapshot: Value = sqlx::query_scalar("SELECT snapshot FROM scarlett_workflow_snapshot WHERE run_id=$1 AND workflow_name=$2")
        .bind(&run_id).bind(super::super::approval::WORKFLOW).fetch_one(&pool).await?;
    assert_eq!(snapshot["calls"][0]["approved"], Value::Null);
    assert!(snapshot["calls"][0].get("executionResult").is_none());
    let (status, completed) = send(&router, Method::POST, APPROVE, Some(second)).await?;
    assert_eq!(status, StatusCode::OK, "{completed}");
    assert_eq!(completed["text"], ANSWER);
    assert_eq!(provider.requests().len(), 3);
    Ok(())
}

#[tokio::test]
async fn later_approval_preserves_previous_results_and_usage_without_replaying() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    seed(&pool).await?;
    two_round_agent(&pool, false).await?;
    let provider = Loopback::start().await?;
    let router = provider.router(router);
    let run_id = format!("later-{}", uuid::Uuid::new_v4());
    let (status, pending) = generate(&router, "stored-native-agent", json!({"messages":REQUEST_LATER,"runId":run_id})).await?;
    assert_eq!(status, StatusCode::OK, "{pending}");
    assert_eq!(pending["finishReason"], "suspended");
    assert_eq!(pending["suspendPayload"]["requireToolApproval"]["toolCallId"], "call_later");
    let (status, completed) = send(&router, Method::POST, APPROVE, Some(decision(&run_id, &pending))).await?;
    assert_eq!(status, StatusCode::OK, "{completed}");
    assert_eq!(completed["text"], ANSWER);
    assert_eq!(completed["totalUsage"]["totalTokens"], 48, "{completed}");
    assert_eq!(completed["steps"][0]["toolResults"][0]["payload"]["toolCallId"], "call_fixture", "{completed}");
    assert_eq!(completed["steps"][1]["toolResults"][0]["payload"]["toolCallId"], "call_later", "{completed}");
    assert_eq!(completed["toolResults"].as_array().map(Vec::len), Some(2));
    let requests = provider.requests();
    assert_eq!(requests.len(), 3);
    let calls: Vec<_> = requests[2]["input"].as_array().ok_or("missing continuation input")?.iter()
        .filter(|item| item["type"] == "function_call_output").map(|item| &item["call_id"]).collect();
    assert_eq!(calls, [&json!("call_fixture"), &json!("call_later")]);
    Ok(())
}

#[tokio::test]
async fn newly_protected_batch_peer_requires_its_own_decision() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    seed(&pool).await?;
    let schema = json!({"json":{"type":"object","properties":{}}}).to_string();
    sqlx::query("UPDATE scarlett_agent_versions SET tools=$1 WHERE id='ver-stored-native' AND org_id=$2 AND project_id=$3")
        .bind(json!({
            "agents":{"id":LIST_TOOL,"description":"Find agents","inputSchema":schema,"requireApproval":true},
            "tools":{"id":"list-available-tools","description":"Find tools","inputSchema":schema}
        }))
        .bind("local").bind(PROJECT).execute(&pool).await?;
    let provider = Loopback::start().await?;
    let router = provider.router(router);
    let run_id = format!("batch-mixed-{}", uuid::Uuid::new_v4());
    let (status, suspended) = generate(&router, "stored-native-agent", json!({"messages":REQUEST_BATCH,"runId":run_id})).await?;
    assert_eq!(status, StatusCode::OK, "{suspended}");
    assert_eq!(suspended["finishReason"], "suspended");
    assert_eq!(suspended["suspendPayload"]["requireToolApproval"]["toolCallId"], "call_fixture");
    assert_eq!(suspended["toolResults"], json!([]));
    assert_eq!(provider.requests().len(), 1);
    sqlx::query(r#"UPDATE scarlett_agent_versions SET "defaultOptions"=$1 WHERE id='ver-stored-native' AND org_id=$2 AND project_id=$3"#)
        .bind(json!({"requireToolApproval":true})).bind("local").bind(PROJECT).execute(&pool).await?;
    let (status, pending) = send(&router, Method::POST, APPROVE, Some(decision(&run_id, &suspended))).await?;
    assert_eq!(status, StatusCode::OK, "{pending}");
    assert_eq!(pending["suspendPayload"]["requireToolApproval"]["toolCallId"], "call_later");
    assert_eq!(provider.requests().len(), 1, "no continuation before the newly required decision");
    let snapshot: Value = sqlx::query_scalar("SELECT snapshot FROM scarlett_workflow_snapshot WHERE run_id=$1 AND workflow_name=$2")
        .bind(&run_id).bind(super::super::approval::WORKFLOW).fetch_one(&pool).await?;
    assert_eq!(snapshot["calls"][0]["approved"], true);
    assert_eq!(snapshot["calls"][1]["approved"], Value::Null);
    assert!(snapshot["calls"].as_array().ok_or("missing calls")?.iter().all(|call| call.get("executionResult").is_none()));
    let (status, completed) = send(&router, Method::POST, APPROVE, Some(decision(&run_id, &pending))).await?;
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
        .bind("local")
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
        Some(decision(&run_id, &first))).await?;
    assert_eq!(status, StatusCode::OK, "{second}");
    assert_eq!(second["finishReason"], "suspended");
    assert_eq!(second["suspendPayload"]["requireToolApproval"]["toolCallId"], "call_later");
    assert_eq!(provider.requests().len(), 1);
    assert_eq!(second["toolResults"], json!([]));
    let (status, completed) = send(&router, Method::POST,
        "/api/agents/stored-native-agent/approve-tool-call-generate",
        Some(decision(&run_id, &second))).await?;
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
