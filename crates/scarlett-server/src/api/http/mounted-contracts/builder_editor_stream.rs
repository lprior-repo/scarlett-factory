use super::*;
use crate::units::{agent_generate::ProviderEndpointOverride, builder::planning::Project};
use axum::{Extension, Json, response::IntoResponse, routing::post};
use std::sync::{Arc, atomic::{AtomicUsize, Ordering}};
use tokio::net::TcpListener;

const PATH: &str = "/api/editor/workflow-builder/stream";
const OTHER: &str = "a7100000-0000-4000-8000-000000000083";
const RUN: &str = "editor-scoped-run";
const INSTRUCTIONS: &str = "Explain the workflow before making changes.";
const PROMPT: &str = "Show the wait workflow.";

fn request_body(run: &str) -> Value {
    json!({"runId":run,"model":"openai/gpt-4o-mini","activeTools":[],
        "instructions":INSTRUCTIONS,"modelSettings":{"temperature":0.25,"topP":0.8},
        "messages":[{"role":"user","content":PROMPT}]})
}

fn expected_wire() -> Value {
    json!({"model":"gpt-4o-mini","stream":true,"temperature":0.25,"top_p":0.8,
        "input":[{"role":"system","content":INSTRUCTIONS},
                 {"role":"user","content":[{"type":"input_text","text":PROMPT}]}]})
}

#[tokio::test]
async fn editor_stream_sends_exact_provider_request_and_keeps_the_run_in_its_project() -> TestResult {
    let fx = fixture().await?;
    let root = tempfile::tempdir()?;
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}/v1", listener.local_addr()?);
    let key = uuid::Uuid::new_v4().simple().to_string();
    let authorization = axum::http::HeaderValue::from_str(&format!("Bearer {key}"))?;
    let calls = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&calls);
    let provider = Router::new().route("/v1/responses", post(move |headers: HeaderMap, Json(body): Json<Value>| {
        let valid = headers.get(header::AUTHORIZATION) == Some(&authorization)
            && body == expected_wire();
        counted.fetch_add(1, Ordering::Relaxed);
        async move {
            if !valid {
                return (StatusCode::UNPROCESSABLE_ENTITY, "Unexpected provider request").into_response();
            }
            super::workflowbuilder::answer(true, "editor", true)
        }
    }));
    let server = tokio::spawn(async move { axum::serve(listener, provider).await });
    let _server = AbortProvider(server.abort_handle());
    let app = router_without_local_store(&fx)
        .layer(Extension(Project(root.path().to_path_buf())))
        .layer(Extension(ProviderEndpointOverride { base, key }));
    let owner = mcp_authenticated(&fx, app.clone(), V1_PROJECT).await?;
    let other = mcp_authenticated(&fx, app, OTHER).await?;
    check_project_bound_stream(&fx, &owner, &other, &calls).await
}

struct AbortProvider(tokio::task::AbortHandle);

impl Drop for AbortProvider {
    fn drop(&mut self) {
        self.0.abort();
    }
}

async fn check_project_bound_stream(fx: &Fixture, owner: &Router, other: &Router, calls: &AtomicUsize) -> TestResult {
    let rejected = raw_project(owner, Method::POST, PATH, Some(OTHER), Some(request_body(RUN))).await?;
    assert_eq!(rejected.0, StatusCode::NOT_FOUND);
    assert_eq!(calls.load(Ordering::Relaxed), 0);
    assert_stream(owner, V1_PROJECT, RUN).await?;
    let project: String = sqlx::query_scalar("SELECT snapshot->>'projectId' FROM scarlett_workflow_snapshot WHERE workflow_name = $1 AND run_id = $2")
        .bind(scarlett_runtime::pg::workflow_history_import::NATIVE_AGENT_STREAM)
        .bind(RUN).fetch_one(&fx.pool).await?;
    assert_eq!(project, V1_PROJECT);
    let (status, _, body) = raw_project(other, Method::POST, PATH, Some(OTHER), Some(request_body(RUN))).await?;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(serde_json::from_slice::<Value>(&body)?["error"], "Run id can't be used");
    assert_eq!(calls.load(Ordering::Relaxed), 1);
    assert_stream(other, OTHER, "editor-other-run").await?;
    assert_eq!(calls.load(Ordering::Relaxed), 2);
    Ok(())
}

async fn assert_stream(router: &Router, project: &str, run: &str) -> TestResult {
    let (status, headers, stream) = raw_project(router, Method::POST, PATH, Some(project), Some(request_body(run))).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers[header::CONTENT_TYPE], "text/event-stream");
    let events = std::str::from_utf8(&stream)?.lines().filter_map(|line| line.strip_prefix("data: "))
        .filter(|data| *data != "[DONE]").map(serde_json::from_str::<Value>).collect::<Result<Vec<_>, _>>()?;
    assert!(events.iter().any(|event| event["type"] == "start" && event["runId"] == run));
    assert!(events.iter().any(|event| event["type"] == "finish" && event["runId"] == run));
    assert!(events.iter().any(|event| event["type"] == "text-delta" && event["payload"]["text"] == "Saved."));
    assert!(!events.iter().any(|event| event["type"] == "error"));
    Ok(())
}
