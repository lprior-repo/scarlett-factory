use axum::{Json, Router, body::to_bytes, http::StatusCode, routing::post};
use serde_json::{Value, json};
use tokio::sync::oneshot;

use super::{HeaderMap, RigHttp, WireRequest, tool_run_result};
use scarlett_runtime::knowledge_context::KnowledgeExecutionContext;

fn builder() -> super::BuilderStore {
    let storage = crate::units::agent_controller::test_support::storage_at(
        "postgres://factory:factory@127.0.0.1:1/scarlett_test",
    );
    super::BuilderStore {
        pool: storage.pool,
        browser: None,
        scope: None,
    }
}

#[tokio::test]
async fn classifier_listing_requires_project_scope() {
    let error = builder().call("list-available-classifiers", &json!({})).await;
    assert_eq!(error, Err(json!({"error":"project scope required"}).to_string()));
}

fn call(name: &str) -> Value {
    json!({"output":[{"type":"function_call","id":"fc_1","call_id":"call_1","name":name,"arguments":"{}"}]})
}

fn wire() -> WireRequest {
    WireRequest {
        path: "/v1/responses".into(),
        headers: [("content-type".into(), "application/json".into())].into(),
        body: json!({"model":"gpt-4o-mini","input":[{"role":"user","content":"hi"}]}),
    }
}

#[tokio::test]
async fn continuation_provider_failure_is_not_reported_as_an_unported_route() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (sent, received) = oneshot::channel();
    let sent = std::sync::Arc::new(std::sync::Mutex::new(Some(sent)));
    let app = Router::new().route(
        "/v1/responses",
        post(move |Json(body): Json<Value>| {
            let sent = sent.clone();
            async move {
                if let Some(sent) = sent.lock().unwrap().take() {
                    let _ = sent.send(body);
                }
                (StatusCode::SERVICE_UNAVAILABLE, "unavailable")
            }
        }),
    );
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let response = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        tool_run_result(
            &RigHttp::new(format!("http://{addr}")).unwrap(),
            &wire(),
            call("list-available-tools"),
            &HeaderMap::new(),
            "openai/gpt-4o-mini",
            &[],
            &["list-available-tools"],
            &["list-available-tools"],
            &builder(),
            None,
            false,
            None,
            &KnowledgeExecutionContext::new("org", uuid::Uuid::nil()),
            &HeaderMap::new(),
            "run-1",
            None,
            Vec::new(),
        ),
    )
    .await
    .expect("provider continuation completes")
    .expect_err("provider continuation fails");
    assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
    let body = to_bytes(response.into_body(), 1024).await.unwrap();
    assert_eq!(
        serde_json::from_slice::<Value>(&body).unwrap(),
        json!({"error":"Model provider request failed"})
    );
    let sent = tokio::time::timeout(std::time::Duration::from_secs(5), received)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(sent["input"][2]["type"], "function_call_output");
    assert_eq!(sent["input"][2]["call_id"], "call_1");
    server.abort();
    let _ = server.await;
}

#[tokio::test]
async fn rig_loopback_continuation_preserves_call_result_pairs() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (sent, received) = oneshot::channel();
    let sent = std::sync::Arc::new(std::sync::Mutex::new(Some(sent)));
    let app = Router::new().route(
        "/v1/responses",
        post(move |Json(body): Json<Value>| {
            let sent = sent.clone();
            async move {
                if let Some(sent) = sent.lock().unwrap().take() {
                    let _ = sent.send(body);
                }
                Json(json!({"id":"resp_final","output":[]}))
            }
        }),
    );
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let response = tool_run_result(
        &RigHttp::new(format!("http://{addr}")).unwrap(),
        &wire(),
        json!({"output":[
            {"type":"function_call","id":"fc_1","call_id":"call_1","name":"list-available-agents","arguments":"{}"},
            {"type":"function_call","id":"fc_2","call_id":"call_2","name":"list-available-tools","arguments":"{}"}
        ]}),
        &HeaderMap::new(),
        "gpt-4o-mini",
        &[],
        &["list-available-agents", "list-available-tools"],
        &["list-available-agents", "list-available-tools"],
        &builder(),
        None,
        false,
        None,
        &KnowledgeExecutionContext::new("org", uuid::Uuid::nil()),
        &HeaderMap::new(),
        "run-1",
        None,
        Vec::new(),
    )
    .await;
    assert!(response.is_ok(), "{response:?}");
    let sent = tokio::time::timeout(std::time::Duration::from_secs(5), received)
        .await
        .unwrap()
        .unwrap();
    let input = sent["input"].as_array().unwrap();
    assert_eq!(input.len(), 5);
    assert_eq!(input[1]["type"], "function_call");
    assert_eq!(input[1]["call_id"], "call_1");
    assert_eq!(input[2]["type"], "function_call_output");
    assert_eq!(input[2]["call_id"], "call_1");
    assert_eq!(input[3]["type"], "function_call");
    assert_eq!(input[3]["call_id"], "call_2");
    assert_eq!(input[4]["type"], "function_call_output");
    assert_eq!(input[4]["call_id"], "call_2");
    server.abort();
    let _ = server.await;
}

#[tokio::test]
async fn missing_registered_tool_handler_remains_an_explicit_fallback() {
    let response = tool_run_result(
        &RigHttp::new("http://127.0.0.1:1").unwrap(),
        &wire(),
        call("unimplemented-tool"),
        &HeaderMap::new(),
        "openai/gpt-4o-mini",
        &[],
        &["unimplemented-tool"],
        &["unimplemented-tool"],
        &builder(),
        None,
        false,
        None,
        &KnowledgeExecutionContext::new("org", uuid::Uuid::nil()),
        &HeaderMap::new(),
        "run-1",
        None,
        Vec::new(),
    )
    .await
    .expect_err("missing handler is unavailable");
    assert_eq!(response.status(), StatusCode::NOT_IMPLEMENTED);
    let body = to_bytes(response.into_body(), 1024).await.unwrap();
    assert_eq!(
        serde_json::from_slice::<Value>(&body).unwrap(),
        json!({"error":"native_route_unavailable"})
    );
}

#[tokio::test]
async fn malformed_continuation_saves_the_committed_task_in_assistant_history()
-> Result<(), Box<dyn std::error::Error>> {
    use replay_db_rs::{ReplayDb, ToolPaths};
    use std::sync::{Arc, Mutex};
    use tower::ServiceExt;

    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let storage = crate::units::agent_controller::test_support::storage_at(&db.url());
    let pool = storage.pool.clone();
    let project = crate::units::contract::agent_api::stored_scope::test_support::PROJECT;
    crate::fresh_schema::ensure_public_schema(&mut *pool.acquire().await?).await?;
    sqlx::query("INSERT INTO projects (id, org_id, created_by, name, created_at, updated_at) VALUES ($1, 'local', 'local', 'Fixture', now(), now())")
        .bind(project).execute(&pool).await?;
    let scope = scarlett_runtime::pg::memory_api::MemoryScope::new("local", project);
    assert!(scarlett_runtime::pg::memory_api::ensure_thread(&pool, &scope, "tool-failure-thread", "fixture-resource").await?);
    let requests = Arc::new(Mutex::new(Vec::<Value>::new()));
    let captured = Arc::clone(&requests);
    let provider = Router::new().route("/v1/responses", post(move |Json(body): Json<Value>| {
        let captured = Arc::clone(&captured);
        async move {
            let mut sent = captured.lock().expect("provider requests");
            sent.push(body);
            let item = if sent.len() == 1 {
                let arguments = json!({"tasks":[{"content":"Retain the task","status":"pending","activeForm":"Retaining the task"}]});
                json!({"type":"function_call","status":"completed","id":"fc_saved","call_id":"call_saved","name":"task_write","arguments":arguments.to_string()})
            } else {
                json!({"type":"function_call","status":"completed","id":"fc_malformed","call_id":"call_malformed","name":"task_write"})
            };
            Json(json!({"id":format!("resp_{}",sent.len()),"status":"completed","output":[item]}))
        }
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}/v1", listener.local_addr()?);
    let server = tokio::spawn(async move { axum::serve(listener, provider).await });
    let app = crate::units::test_app(storage).layer(axum::Extension(super::ProviderEndpointOverride {
        base, key:"fixture-key".to_owned(),
    }));
    let request = axum::http::Request::post("/api/agents/code-agent/generate")
        .extension(crate::connection_metadata::loopback())
        .header("origin", "http://localhost").header("host", "localhost")
        .header("content-type", "application/json").header("x-scarlett-project", project.to_string())
        .body(axum::body::Body::from(json!({"model":"openai/gpt-4o-mini","activeTools":["task_write"],
            "memory":{"thread":"tool-failure-thread","resource":"fixture-resource"},"messages":"Write a task."}).to_string()))?;
    let response = tokio::time::timeout(std::time::Duration::from_secs(5), app.oneshot(request)).await??;
    server.abort();
    let status = response.status();
    let error: Value = serde_json::from_slice(&to_bytes(response.into_body(), 4096).await?)?;
    assert_eq!(status, StatusCode::BAD_GATEWAY, "{error}");
    let continuations = requests.lock().expect("provider requests").pop().expect("continuation");
    assert_eq!(requests.lock().expect("provider requests").len(), 1);
    let output = continuations["input"].as_array().expect("input").iter()
        .find(|item| item["type"] == "function_call_output").expect("function call output");
    assert_eq!(output["call_id"], "call_saved");
    let result: Value = serde_json::from_str(output["output"].as_str().expect("tool output"))?;
    let tasks: Value = sqlx::query_scalar(r#"SELECT "value" FROM scarlett_thread_state WHERE "threadId"=$1 AND "type"='task' AND org_id='local' AND project_id=$2"#)
        .bind("tool-failure-thread").bind(project).fetch_one(&pool).await?;
    assert_eq!(tasks[0]["content"], "Retain the task");
    assert_eq!(tasks[0]["status"], "pending");
    assert_eq!(result["isError"], false);
    assert_eq!(result["tasks"], tasks);
    let assistant: Value = sqlx::query_scalar("SELECT content::jsonb FROM scarlett_messages WHERE thread_id=$1 AND org_id='local' AND project_id=$2 AND role='assistant'")
        .bind("tool-failure-thread").bind(project).fetch_one(&pool).await?;
    let calls: Vec<_> = assistant["parts"].as_array().expect("assistant parts").iter()
        .filter_map(|part| part.get("toolInvocation")).collect();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0]["toolCallId"], "call_saved");
    assert_eq!(calls[0]["result"], result);
    assert_eq!(error, json!({"error":"Model provider request failed"}));
    Ok(())
}
