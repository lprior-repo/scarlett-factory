use super::*;

const PREPARE: &str = "/api/agents/stored-native-agent/prepare";
const STREAM: &str = "/api/agents/stored-native-agent/stream";

#[tokio::test]
async fn stream_uses_the_requested_instructions_instead_of_the_saved_instructions()
-> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    seed(&pool).await?;
    let provider = super::stored_input_tests::streaming_provider().await?;
    let router = provider.router(router);
    let instructions = "Use only the reporting instructions for this turn.";
    let prepared = prepare(&router, json!({"messages":PROMPT,"instructions":instructions})).await?;
    assert_eq!(prepared["workflowInput"]["messageListState"]["instructions"], json!([instructions]));
    let events = super::stored_input_tests::stream_events(
        &router,
        STREAM,
        json!({"messages":PROMPT,"instructions":instructions}),
    )
    .await?;
    assert!(events.iter().any(|event| event["type"] == "finish"));
    let requests = provider.requests();
    assert_eq!(requests.len(), 1);
    let wire = requests[0].to_string();
    assert!(wire.contains(instructions), "{wire}");
    assert!(!wire.contains(INSTRUCTIONS), "{wire}");
    Ok(())
}

#[tokio::test]
async fn serialized_preparation_preserves_instructions_in_model_execution() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    seed(&pool).await?;
    let provider = Loopback::start().await?;
    let router = provider.router(router);
    let response = prepare(&router, json!({"messages":"A specific question"})).await?;
    let prepared: Value = serde_json::from_slice(&serde_json::to_vec(&response["workflowInput"])?)?;
    assert_eq!(prepared["messageListState"]["instructions"], json!([INSTRUCTIONS]));
    let (status, output) = generate(&router, "stored-native-agent", json!({"messages":prepared["messages"]})).await?;
    assert_eq!(status, StatusCode::OK, "{output}");
    assert_eq!(output["text"], ANSWER);
    let requests = provider.requests();
    assert_eq!(requests.len(), 1);
    assert!(requests[0].to_string().contains(INSTRUCTIONS));
    assert!(requests[0].to_string().contains("A specific question"));
    Ok(())
}

async fn prepare(router: &Router, body: Value) -> Result<Value, Box<dyn Error>> {
    let (status, response) = send(router, Method::POST, PREPARE, Some(body)).await?;
    assert_eq!(status, StatusCode::OK, "{response}");
    Ok(response)
}

#[tokio::test]
async fn concurrent_conversations_have_independent_run_and_message_ids() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    seed(&pool).await?;
    let provider = Loopback::start().await?;
    let router = provider.router(router);
    let mut runs = std::collections::HashSet::new();
    let mut messages = std::collections::HashSet::new();
    let requests = (0..10).map(|index| {
        prepare(&router, json!({"messages":format!("question {index}"),"context":format!("history {index}"),"instructions":format!("policy {index}")}))
    });
    for (index, result) in futures_util::future::join_all(requests).await.into_iter().enumerate() {
        let body = result?;
        let input = &body["workflowInput"];
        assert_eq!(input["runId"], body["runId"]);
        assert_eq!(input["messageId"], body["messageId"]);
        assert!(runs.insert(uuid::Uuid::parse_str(body["runId"].as_str().ok_or("missing run")?)?));
        assert!(messages.insert(uuid::Uuid::parse_str(body["messageId"].as_str().ok_or("missing message")?)?));
        let state = &input["messageListState"];
        assert_eq!(state["messages"], format!("question {index}"));
        assert_eq!(state["context"], format!("history {index}"));
        assert_eq!(state["instructions"], json!([format!("policy {index}")]));
        let (status, output) = generate(&router, "stored-native-agent", json!({
            "messages":state["messages"], "context":state["context"], "instructions":format!("policy {index}")
        })).await?;
        assert_eq!(status, StatusCode::OK, "{output}");
        assert_eq!(output["text"], ANSWER);
    }
    let requests = provider.requests();
    assert_eq!(requests.len(), 10);
    for (index, request) in requests.iter().enumerate() {
        let request = request.to_string();
        assert!(request.contains(&format!("question {index}")));
        assert!(request.contains(&format!("policy {index}")));
    }
    Ok(())
}

#[tokio::test]
async fn concurrent_explicit_runs_preserve_independent_preparations() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    seed(&pool).await?;
    let requests = (0..12).map(|index| {
        prepare(&router, json!({"runId":format!("run-{index}"),"messages":format!("question {index}"),"context":[format!("history {index}"),format!("detail {index}")],"instructions":format!("policy {index}")}))
    });
    let mut message_ids = std::collections::HashSet::new();
    for (index, result) in futures_util::future::join_all(requests).await.into_iter().enumerate() {
        let body = result?;
        let input = &body["workflowInput"];
        assert_eq!(body["runId"], format!("run-{index}"));
        assert_eq!(input["runId"], body["runId"]);
        assert!(message_ids.insert(body["messageId"].as_str().ok_or("missing message id")?.to_owned()));
        assert_eq!(input["messageListState"]["messages"], format!("question {index}"));
        assert_eq!(input["messageListState"]["context"], json!([format!("history {index}"),format!("detail {index}")]));
        assert_eq!(input["messageListState"]["instructions"], json!([format!("policy {index}")]));
    }
    Ok(())
}

#[tokio::test]
async fn preparation_preserves_empty_messages_and_metadata() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    seed(&pool).await?;
    let messages = json!([{"id":"empty","role":"user","metadata":{"source":"editor"}}, {"role":"assistant","content":"","metadata":{"reviewed":true}}]);
    let response = prepare(&router, json!({"messages":messages})).await?;
    assert_eq!(response["workflowInput"]["messages"], messages);
    assert_eq!(response["workflowInput"]["messageListState"]["messages"], messages);
    Ok(())
}

#[tokio::test]
async fn conversation_round_trip_preserves_agent_and_generation_options() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    seed(&pool).await?;
    let prompts = json!(["first", "second", "third"]);
    let options = json!({"maxSteps":5,"toolChoice":"auto","modelSettings":{"temperature":0.8}});
    let mut request = options.clone();
    request["messages"] = prompts.clone();
    request["memory"] = json!({"thread":{"id":"planning"},"resource":"writer","options":{"lastMessages":10}});
    let response = prepare(&router, request).await?;
    let input: Value = serde_json::from_slice(&serde_json::to_vec(&response["workflowInput"])?)?;
    assert_eq!(input["agentId"], "stored-native-agent");
    assert_eq!(input["agentName"], "Stored Native Agent");
    assert_eq!(input["messageListState"]["instructions"], json!([INSTRUCTIONS]));
    assert_eq!(input["messageListState"]["messages"], prompts);
    assert_eq!(input["modelConfig"], json!({"provider":"openai","modelId":MODEL}));
    assert_eq!(input["options"], options);
    assert_eq!(input["toolsMetadata"], json!([]));
    assert_eq!(input["state"], json!({"threadId":"planning","resourceId":"writer","memoryConfig":{"lastMessages":10}}));
    Ok(())
}

#[tokio::test]
async fn preparation_serializes_execution_options_and_messages() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    seed(&pool).await?;
    let messages = json!([{"role":"user","content":"Review this"}]);
    let options = json!({
        "maxSteps": 3,
        "maxProcessorRetries": 4,
        "savePerStep": true,
        "structuredOutput": {"schema":{"type":"object","properties":{"ok":{"type":"boolean"}}}},
        "tracingOptions": {"traceId":"trace-123","tags":["review"]},
        "versions": {"defaultStatus":"published"}
    });
    let mut request = options.clone();
    request["messages"] = messages.clone();
    let response = prepare(&router, request).await?;
    let restored: Value = serde_json::from_slice(&serde_json::to_vec(&response["workflowInput"])?)?;
    assert_eq!(restored["options"], options);
    assert_eq!(restored["messages"], messages);
    assert_eq!(restored["messageListState"]["messages"], messages);
    Ok(())
}

#[tokio::test]
async fn preparation_round_trips_image_message() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    seed(&pool).await?;
    let messages = json!([{"role":"user","content":[{"type":"text","text":"Describe"},{"type":"image","image":"data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII="}]}]);
    let response = prepare(&router, json!({"messages":messages})).await?;
    let serialized = serde_json::to_vec(&response["workflowInput"])?;
    let restored: Value = serde_json::from_slice(&serialized)?;
    assert_eq!(restored["messages"], messages);
    assert_eq!(restored["messageListState"]["messages"], messages);
    Ok(())
}

#[tokio::test]
async fn preparation_serializes_resolved_model_settings() -> Result<(), Box<dyn Error>> {
    use crate::units::contract::agent_api::stored_scope::test_support::{ORG, PROJECT};
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    seed(&pool).await?;
    sqlx::query(r#"UPDATE scarlett_agent_versions SET "defaultOptions"=$1 WHERE id='ver-stored-native' AND org_id=$2 AND project_id=$3"#)
        .bind(json!({"modelSettings":{"temperature":0.2,"topP":0.7}}))
        .bind(ORG).bind(PROJECT).execute(&pool).await?;
    let response = prepare(&router, json!({"messages":PROMPT,"modelSettings":{"temperature":0.6}})).await?;
    let serialized = serde_json::to_vec(&response["workflowInput"])?;
    let restored: Value = serde_json::from_slice(&serialized)?;
    assert_eq!(restored["options"]["modelSettings"], json!({"temperature":0.6,"topP":0.7}));
    Ok(())
}

#[tokio::test]
async fn reasoning_preparation_round_trips_provider_options() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    seed(&pool).await?;
    let settings = json!({"openai":{"reasoningEffort":"high"}});
    let response = prepare(&router, json!({
        "messages":"Explain the tradeoff", "model":"openai/o4-mini",
        "providerOptions":settings
    })).await?;
    let input: Value = serde_json::from_slice(&serde_json::to_vec(&response["workflowInput"])?)?;
    assert_eq!(input["modelConfig"], json!({"provider":"openai","modelId":"o4-mini"}));
    assert_eq!(input["messageListState"]["messages"], "Explain the tradeoff");
    assert_eq!(input["options"]["providerOptions"], settings);
    Ok(())
}

#[tokio::test]
async fn explicit_identity_and_empty_instructions_survive_preparation() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    seed(&pool).await?;
    let id = "review-agent_with-dashes";
    let (status, created) = send(&router, Method::POST, "/api/stored/agents", Some(json!({
        "id":id,"name":"Release reviewer","instructions":"","model":{"provider":"openai","name":MODEL}
    }))).await?;
    assert_eq!(status, StatusCode::OK, "{created}");
    assert_eq!(created["id"], id);
    assert_eq!(created["name"], "Release reviewer");
    let path = format!("/api/agents/{id}/prepare");
    let (status, response) = send(&router, Method::POST, &path, Some(json!({"messages":PROMPT,"memory":{"thread":"review"}}))).await?;
    assert_eq!(status, StatusCode::OK, "{response}");
    let input = &response["workflowInput"];
    assert_eq!(input["agentId"], id);
    assert_eq!(input["agentName"], "Release reviewer");
    assert_eq!(input["messageListState"]["instructions"], json!([]));
    assert_eq!(input["state"]["threadId"], "review");
    assert!(input["state"].get("resourceId").is_none());
    let provider = Loopback::start().await?;
    let router = provider.router(router);
    let (status, output) = generate(&router, id, json!({"messages":"Identity check"})).await?;
    assert_eq!(status, StatusCode::OK, "{output}");
    assert_eq!(output["text"], ANSWER);
    let requests = provider.requests();
    assert_eq!(requests.len(), 1);
    assert!(requests[0].to_string().contains("Identity check"));
    assert!(!requests[0].to_string().contains(INSTRUCTIONS));
    Ok(())
}

#[tokio::test]
async fn preparation_rejects_malformed_recall_limits() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    seed(&pool).await?;
    for value in [json!(-1), json!(true), json!(1.5)] {
        let (status, response) = send(&router, Method::POST, PREPARE, Some(json!({
            "messages":PROMPT,"memory":{"thread":"thread","resource":"local","options":{"lastMessages":value}}
        }))).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{response}");
        assert_eq!(response["issues"][0]["field"], "memory.options.lastMessages");
    }
    Ok(())
}
