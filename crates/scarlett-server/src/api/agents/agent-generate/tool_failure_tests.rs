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
