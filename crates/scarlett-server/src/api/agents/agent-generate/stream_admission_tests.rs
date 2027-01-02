use super::stored_input_tests::{stream_events, streaming_provider};
use super::*;
use crate::units::contract::agent_api::stored_scope::test_support::PROJECT;

const STREAM: &str = "/api/agents/stored-native-agent/stream";

#[tokio::test]
async fn streamed_events_reach_only_subscribers_for_the_scoped_run() -> Result<(), Box<dyn Error>> {
    use scarlett_runtime::stream::run_events::{RunEvents, RunTopic};
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    seed(&pool).await?;
    let provider = streaming_provider().await?;
    let router = provider.router(router);
    let run = uuid::Uuid::new_v4().to_string();
    let topic = RunTopic { organization: "local".to_owned(), project: PROJECT, run: run.clone() };
    let mut subscriber = RunEvents::shared().subscribe(topic).ok_or("subscriber capacity")?;
    let events = stream_events(&router, STREAM, json!({"messages":PROMPT,"runId":run})).await?;
    let mut received = Vec::new();
    for _ in 0..events.len() {
        received.push((*tokio::time::timeout(Duration::from_secs(1), subscriber.recv()).await?.ok_or("subscription closed")?).clone());
    }
    assert_eq!(received, events);
    assert_eq!(stream_text(&received), ANSWER);
    assert_eq!(received.last().ok_or("missing finish")?["type"], "finish");
    Ok(())
}

fn stream_text(events: &[Value]) -> String {
    events
        .iter()
        .filter(|event| event["type"] == "text-delta")
        .filter_map(|event| event["payload"]["text"].as_str())
        .collect()
}

#[tokio::test]
async fn stream_skips_the_disabled_model_and_returns_enabled_output() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    seed(&pool).await?;
    sqlx::query(r#"UPDATE scarlett_agent_versions SET "modelList"=$1 WHERE id='ver-stored-native' AND org_id=$2 AND project_id=$3"#)
        .bind(json!([
            {"id":"disabled","provider":"openai","modelId":MODEL,"enabled":false,"maxRetries":0},
            {"id":"enabled","provider":"openai","modelId":PUBLIC_MODEL,"enabled":true,"maxRetries":0}
        ]))
        .bind("local")
        .bind(PROJECT)
        .execute(&pool)
        .await?;
    let provider = streaming_provider().await?;
    let router = provider.router(router);
    let events = stream_events(&router, STREAM, json!({"messages":PROMPT})).await?;
    assert_eq!(stream_text(&events), ANSWER);
    let requests = provider.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0]["model"], PUBLIC_MODEL);
    Ok(())
}

#[tokio::test]
async fn stream_falls_back_to_another_provider() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    seed(&pool).await?;
    sqlx::query(r#"UPDATE scarlett_agent_versions SET "modelList"=$1 WHERE id='ver-stored-native' AND org_id=$2 AND project_id=$3"#)
        .bind(json!([
            {"id":"primary","provider":"openai","modelId":MODEL,"enabled":true,"maxRetries":0},
            {"id":"backup","provider":"anthropic","modelId":"claude-backup","enabled":true,"maxRetries":0}
        ]))
        .bind("local").bind(PROJECT).execute(&pool).await?;
    let captured = Arc::new(Mutex::new(Vec::new()));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}/v1", listener.local_addr()?);
    let app = Router::new()
        .route("/v1/responses", post(|State(captured): State<Arc<Mutex<Vec<Value>>>>, Json(body): Json<Value>| async move {
            captured.lock().unwrap().push(body);
            (StatusCode::TOO_MANY_REQUESTS, "temporary").into_response()
        }))
        .route("/v1/messages", post(|State(captured): State<Arc<Mutex<Vec<Value>>>>, Json(body): Json<Value>| async move {
            captured.lock().unwrap().push(body);
            let body = concat!(
                "data: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_backup\",\"content\":[],\"usage\":{\"input_tokens\":2}}}\n\n",
                "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"Backup answer.\"}}\n\n",
                "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":3}}\n\n",
                "data: {\"type\":\"message_stop\"}\n\n"
            );
            ([(header::CONTENT_TYPE,"text/event-stream")], body).into_response()
        })).with_state(captured.clone());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let provider = Loopback { base, captured, server };
    let events = stream_events(&provider.router(router), STREAM, json!({"messages":PROMPT})).await?;
    assert_eq!(stream_text(&events), "Backup answer.");
    let requests = provider.requests();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0]["model"], MODEL);
    assert_eq!(requests[1]["model"], "claude-backup");
    assert!(requests[1]["messages"].is_array());
    Ok(())
}

#[tokio::test]
async fn stream_retries_primary_before_success() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    seed(&pool).await?;
    sqlx::query(r#"UPDATE scarlett_agent_versions SET "modelList"=$1 WHERE id='ver-stored-native' AND org_id=$2 AND project_id=$3"#)
        .bind(json!([
            {"id":"primary","provider":"openai","modelId":MODEL,"enabled":true,"maxRetries":1},
            {"id":"backup","provider":"openai","modelId":PUBLIC_MODEL,"enabled":true,"maxRetries":0}
        ]))
        .bind("local").bind(PROJECT).execute(&pool).await?;
    let captured = Arc::new(Mutex::new(Vec::new()));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}/v1", listener.local_addr()?);
    let app = Router::new().route("/v1/responses", post(
        |State(captured): State<Arc<Mutex<Vec<Value>>>>, Json(body): Json<Value>| async move {
            let count = {
                let mut requests = captured.lock().unwrap();
                requests.push(body);
                requests.len()
            };
            if count == 1 {
                return (StatusCode::TOO_MANY_REQUESTS, "temporary".to_owned()).into_response();
            }
            let item = json!({"type":"message","id":"msg-retry","role":"assistant","content":[{"type":"output_text","text":ANSWER}]});
            let events = [
                json!({"type":"response.output_item.added","item":{"type":"message","id":"msg-retry","role":"assistant","content":[]}}),
                json!({"type":"response.output_text.delta","item_id":"msg-retry","output_index":0,"content_index":0,"delta":ANSWER}),
                json!({"type":"response.output_item.done","item":item}),
                json!({"type":"response.completed","response":{"id":"response-retry","status":"completed","output":[item],"usage":{"input_tokens":3,"output_tokens":4,"total_tokens":7}}}),
            ];
            let body = events.iter().map(|event| format!("data: {event}\n\n")).collect::<String>();
            ([(header::CONTENT_TYPE,"text/event-stream")], body).into_response()
        }
    )).with_state(captured.clone());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let provider = Loopback { base, captured, server };
    let events = stream_events(&provider.router(router), STREAM, json!({"messages":PROMPT})).await?;
    assert_eq!(stream_text(&events), ANSWER);
    let requests = provider.requests();
    assert_eq!(requests.len(), 2);
    assert!(requests.iter().all(|request| request["model"] == MODEL));
    Ok(())
}

#[tokio::test]
async fn stream_falls_back_after_primary_retries_and_reports_final_failure() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    seed(&pool).await?;
    sqlx::query(r#"UPDATE scarlett_agent_versions SET "modelList"=$1 WHERE id='ver-stored-native' AND org_id=$2 AND project_id=$3"#)
        .bind(json!([
            {"id":"primary","provider":"openai","modelId":MODEL,"enabled":true,"maxRetries":1},
            {"id":"backup","provider":"openai","modelId":PUBLIC_MODEL,"enabled":true,"maxRetries":0}
        ]))
        .bind("local").bind(PROJECT).execute(&pool).await?;
    let captured = Arc::new(Mutex::new(Vec::new()));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}/v1", listener.local_addr()?);
    let app = Router::new().route("/v1/responses", post(
        |State(captured): State<Arc<Mutex<Vec<Value>>>>, Json(body): Json<Value>| async move {
            let (count, fail_all, uncertain) = {
                let mut requests = captured.lock().unwrap();
                let fail_all = body["input"].to_string().contains("exhaust all models");
                let uncertain = body["input"].to_string().contains("uncertain outcome");
                requests.push(body);
                (requests.len(), fail_all, uncertain)
            };
            if uncertain {
                return (StatusCode::SERVICE_UNAVAILABLE, "temporary".to_owned()).into_response();
            }
            if count <= 2 || fail_all {
                return (StatusCode::TOO_MANY_REQUESTS, "temporary".to_owned()).into_response();
            }
            let item = json!({"type":"message","id":"fallback","role":"assistant","content":[{"type":"output_text","text":ANSWER}]});
            let events = [
                json!({"type":"response.output_item.added","item":{"type":"message","id":"fallback","role":"assistant","content":[]}}),
                json!({"type":"response.output_text.delta","item_id":"fallback","output_index":0,"content_index":0,"delta":ANSWER}),
                json!({"type":"response.output_item.done","item":item}),
                json!({"type":"response.completed","response":{"id":"fallback","status":"completed","output":[item],"usage":{"input_tokens":3,"output_tokens":4,"total_tokens":7}}}),
            ];
            let body = events.iter().map(|event| format!("data: {event}\n\n")).collect::<String>();
            ([(header::CONTENT_TYPE,"text/event-stream")], body).into_response()
        }
    )).with_state(captured.clone());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let provider = Loopback { base, captured, server };
    let router = provider.router(router);
    let events = stream_events(&router, STREAM, json!({"messages":PROMPT})).await?;
    assert_eq!(stream_text(&events), ANSWER);
    let requests = provider.requests();
    assert_eq!(requests.iter().map(|request| &request["model"]).collect::<Vec<_>>(), vec![&json!(MODEL), &json!(MODEL), &json!(PUBLIC_MODEL)]);
    let response = send_raw(&router, Method::POST, STREAM, Some(json!({"messages":[{"role":"user","content":"exhaust all models"}]}))).await?;
    assert!(!response.status().is_success());
    let requests = provider.requests();
    assert_eq!(requests.len(), 6);
    assert_eq!(requests[3]["model"], MODEL);
    assert_eq!(requests[4]["model"], MODEL);
    assert_eq!(requests[5]["model"], PUBLIC_MODEL);
    let response = send_raw(&router, Method::POST, STREAM, Some(json!({"messages":[{"role":"user","content":"uncertain outcome"}]}))).await?;
    assert!(!response.status().is_success());
    let requests = provider.requests();
    assert_eq!(requests.len(), 7);
    assert_eq!(requests[6]["model"], MODEL);
    Ok(())
}

#[tokio::test]
async fn stream_validates_stored_context_without_exposing_values() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    seed(&pool).await?;
    sqlx::query(r#"UPDATE scarlett_agent_versions SET "requestContextSchema"=$1 WHERE id='ver-stored-native' AND org_id=$2 AND project_id=$3"#)
        .bind(json!({
            "type":"object","required":["userId","apiKey"],
            "properties":{"userId":{"type":"string"},"apiKey":{"type":"string"}}
        }))
        .bind("local")
        .bind(PROJECT)
        .execute(&pool)
        .await?;
    let provider = streaming_provider().await?;
    let router = provider.router(router);
    let (status, rejected) = send(
        &router, Method::POST, STREAM,
        Some(json!({"messages":PROMPT,"requestContext":{}})),
    ).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(rejected["error"], "Invalid request context for agent \"stored-native-agent\"");
    assert_eq!(rejected["issues"], json!([
        {"field":"requestContext.userId","message":"is required"},
        {"field":"requestContext.apiKey","message":"is required"}
    ]));
    assert!(provider.requests().is_empty());
    let events = stream_events(&router, STREAM, json!({
        "messages":PROMPT,"requestContext":{"userId":"fixture-user","apiKey":"synthetic-context-value"}
    })).await?;
    assert_eq!(stream_text(&events), ANSWER);
    assert_eq!(events.last().ok_or("missing terminal event")?["type"], "finish");
    assert!(!json!(events).to_string().contains("synthetic-context-value"));
    Ok(())
}

#[tokio::test]
async fn stream_composes_instructions_from_request_context() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    seed(&pool).await?;
    sqlx::query("UPDATE scarlett_agent_versions SET instructions=$1 WHERE id='ver-stored-native' AND org_id=$2 AND project_id=$3")
        .bind(json!([{"type":"prompt_block","content":"Serve {{customer.name}}."}]))
        .bind("local").bind(PROJECT).execute(&pool).await?;
    let provider = streaming_provider().await?;
    let router = provider.router(router);
    for (path, name) in [(STREAM, "Ada"), ("/api/agents/stored-native-agent/stream-until-idle", "Lin")] {
        let events = stream_events(&router, path, json!({"messages":PROMPT,"requestContext":{"customer":{"name":name}}})).await?;
        assert_eq!(stream_text(&events), ANSWER);
        assert_eq!(events.last().ok_or("missing finish")?["type"], "finish");
    }
    let requests = provider.requests();
    assert_eq!(requests.len(), 2);
    assert!(requests[0].to_string().contains("Serve Ada."));
    assert!(requests[1].to_string().contains("Serve Lin."));
    Ok(())
}

#[tokio::test]
async fn stream_until_idle_without_tasks_or_memory_returns_text() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    seed(&pool).await?;
    let provider = streaming_provider().await?;
    let router = provider.router(router);
    let events = stream_events(&router, STREAM, json!({"messages":PROMPT,"untilIdle":true})).await?;
    assert_eq!(stream_text(&events), ANSWER);
    assert_eq!(events.last().ok_or("missing terminal event")?["type"], "finish");
    assert!(events.iter().all(|event| !event["type"].as_str().is_some_and(|kind| kind.starts_with("background-task-"))));
    assert_eq!(provider.requests().len(), 1);
    Ok(())
}

#[tokio::test]
async fn preparation_serializes_requested_scorer_settings_in_workflow_input() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    seed(&pool).await?;
    let path = "/api/agents/stored-native-agent/prepare";
    let scorers = json!({"coverage":{"scorer":"keyword-coverage","keywords":["release","notes"],"sampling":{"type":"ratio","rate":0.5}}});
    let (status, prepared) = send(&router, Method::POST, path, Some(json!({
        "messages":PROMPT,"scorers":scorers,"returnScorerData":true
    }))).await?;
    assert_eq!(status, StatusCode::OK, "{prepared}");
    assert_eq!(prepared["workflowInput"]["scorers"], scorers);
    assert_eq!(prepared["workflowInput"]["returnScorerData"], true);
    let (status, plain) = send(&router, Method::POST, path, Some(json!({"messages":PROMPT}))).await?;
    assert_eq!(status, StatusCode::OK, "{plain}");
    assert!(plain["workflowInput"].get("scorers").is_none());
    assert!(plain["workflowInput"].get("returnScorerData").is_none());
    Ok(())
}
