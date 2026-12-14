use std::{
    process::{Command, Stdio},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use axum::{
    Json, Router,
    body::Body,
    http::{HeaderMap, StatusCode, header},
    routing::post,
};
use serde_json::{Value, json};
use tokio::{net::TcpListener, time::timeout};

use crate::units::{
    DispatchRuntime, Feed, Original, factory_mastra_api_agent_controller::test_support, router,
};

const WAIT: Duration = Duration::from_secs(20);
const TOOL_STREAM: &str = concat!(
    "data: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_1\",\"content\":[],\"usage\":{\"input_tokens\":2}}}\n\n",
    "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"tool_use\",\"id\":\"toolu_1\",\"name\":\"list-available-agents\",\"input\":{}}}\n\n",
    "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"{}\"}}\n\n",
    "data: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
    "data: {\"type\":\"message_delta\",\"usage\":{\"output_tokens\":7},\"delta\":{\"stop_reason\":\"tool_use\"}}\n\n",
    "data: {\"type\":\"message_stop\"}\n\n"
);
const TEXT_STREAM: &str = concat!(
    "data: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_2\",\"content\":[],\"usage\":{\"input_tokens\":2}}}\n\n",
    "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"Listed agents.\"}}\n\n",
    "data: {\"type\":\"message_delta\",\"usage\":{\"output_tokens\":7},\"delta\":{\"stop_reason\":\"end_turn\"}}\n\n",
    "data: {\"type\":\"message_stop\"}\n\n"
);

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn parse_events(body: &str) -> Result<Vec<Value>, serde_json::Error> {
    body.lines()
        .filter_map(|line| line.strip_prefix("data: "))
        .filter(|line| *line != "[DONE]")
        .map(serde_json::from_str)
        .collect()
}

async fn child() -> TestResult {
    let storage =
        test_support::storage_at("postgres://factory:factory@127.0.0.1:1/scarlett_rust_parity");
    let (_stop, shutdown) = tokio::sync::watch::channel(false);
    let runtime = DispatchRuntime::new(storage.pool.clone(), shutdown);
    let app = router(
        storage,
        Arc::new(Feed::default()),
        Arc::new(tokio::sync::Notify::new()),
        Original::Disabled,
        runtime,
    );
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let server = tokio::spawn(async move { axum::serve(listener, app).await });
    let client = rig_reqwest::reqwest::Client::builder().no_proxy().build()?;
    let url = format!("http://{addr}/api/agents/workflow-builder/stream");
    let body = json!({"messages":[{"role":"user","content":"List available agents."}],"model":"anthropic/claude-sonnet-4-5","activeTools":["list-available-agents"]});
    let denied = client
        .post(&url)
        .header(header::ORIGIN, "https://foreign.example")
        .header(header::CONTENT_TYPE, "application/json")
        .body(body.to_string())
        .send()
        .await?;
    assert_eq!(denied.status(), StatusCode::UNAUTHORIZED);
    let response = timeout(
        WAIT,
        client
            .post(&url)
            .header(header::CONTENT_TYPE, "application/json")
            .body(body.to_string())
            .send(),
    )
    .await??;
    assert_eq!(response.status(), StatusCode::OK);
    let text = timeout(WAIT, response.text()).await??;
    let events = parse_events(&text)?;
    assert!(events.iter().any(|event| event["type"] == "tool-call"
        && event["payload"]["toolName"] == "list-available-agents"
        && event["payload"]["toolCallId"] == "toolu_1"));
    assert!(
        events.iter().any(|event| event["type"] == "tool-result"
            && event["payload"]["result"]["agents"].is_array())
    );
    assert!(
        events
            .iter()
            .any(|event| event["type"] == "text-delta"
                && event["payload"]["text"] == "Listed agents.")
    );
    assert!(events.iter().any(|event| event["type"] == "finish"));
    assert!(text.ends_with("data: [DONE]\n\n"));
    let disallowed = json!({"messages":[{"role":"user","content":"Save a workflow."}],"model":"anthropic/claude-sonnet-4-5","activeTools":["save-workflow"]});
    let response = client
        .post(&url)
        .header(header::CONTENT_TYPE, "application/json")
        .body(disallowed.to_string())
        .send()
        .await?;
    assert_eq!(response.status(), StatusCode::NOT_IMPLEMENTED);
    let response = timeout(
        WAIT,
        client
            .post(&url)
            .header(header::CONTENT_TYPE, "application/json")
            .body(body.to_string())
            .send(),
    )
    .await??;
    assert_eq!(response.status(), StatusCode::OK);
    let failure = timeout(WAIT, response.text()).await??;
    let events = parse_events(&failure)?;
    assert!(events.iter().any(|event| event["type"] == "error"
        && event["payload"]["error"]["message"] == "Model provider response failed"));
    assert!(!events.iter().any(|event| event["type"] == "finish"));
    assert!(failure.ends_with("data: [DONE]\n\n"));
    let response = timeout(
        WAIT,
        client
            .post(&url)
            .header(header::CONTENT_TYPE, "application/json")
            .body(body.to_string())
            .send(),
    )
    .await??;
    assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
    let rejected = timeout(WAIT, response.text()).await??;
    assert_eq!(
        serde_json::from_str::<Value>(&rejected)?,
        json!({"error":"Invalid streaming response from model provider"})
    );
    let no_tools = json!({"messages":[{"role":"user","content":"Say hello."}],"model":"anthropic/claude-sonnet-4-5","activeTools":[]});
    let response = timeout(
        WAIT,
        client
            .post(&url)
            .header(header::CONTENT_TYPE, "application/json")
            .body(no_tools.to_string())
            .send(),
    )
    .await??;
    assert_eq!(response.status(), StatusCode::OK);
    let plain = timeout(WAIT, response.text()).await??;
    let events = parse_events(&plain)?;
    assert!(events.iter().any(|event| event["type"] == "finish"));
    assert!(!events.iter().any(|event| event["type"] == "tool-call"));
    server.abort();
    let _ = server.await;
    Ok(())
}

#[tokio::test]
async fn anthropic_listing_front_door_stream_and_failure() -> TestResult {
    if std::env::var_os("SCARLETT_ANTHROPIC_LISTING_CHILD").is_some() {
        return child().await;
    }
    let requests = Arc::new(Mutex::new(Vec::<Value>::new()));
    let captured = Arc::clone(&requests);
    let provider = Router::new().route(
        "/v1/messages",
        post(move |headers: HeaderMap, Json(body): Json<Value>| {
            let captured = Arc::clone(&captured);
            async move {
                assert_eq!(
                    headers
                        .get("x-api-key")
                        .and_then(|value| value.to_str().ok()),
                    Some("synthetic")
                );
                let mut requests = captured.lock().unwrap();
                requests.push(body);
                match requests.len() {
                    1 | 3 => (
                        StatusCode::OK,
                        [(header::CONTENT_TYPE, "text/event-stream")],
                        Body::from(TOOL_STREAM),
                    ),
                    2 | 6 => (
                        StatusCode::OK,
                        [(header::CONTENT_TYPE, "text/event-stream")],
                        Body::from(TEXT_STREAM),
                    ),
                    5 => (
                        StatusCode::OK,
                        [(header::CONTENT_TYPE, "text/event-stream")],
                        Body::from(TOOL_STREAM.replace("list-available-agents", "task_write")),
                    ),
                    _ => (
                        StatusCode::SERVICE_UNAVAILABLE,
                        [(header::CONTENT_TYPE, "text/plain")],
                        Body::from("unavailable"),
                    ),
                }
            }
        }),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let server = tokio::spawn(async move { axum::serve(listener, provider).await });
    let executable = std::env::current_exe()?;
    let test_name = format!(
        "{}::anthropic_listing_front_door_stream_and_failure",
        module_path!().split_once("::").unwrap().1
    );
    let output = tokio::task::spawn_blocking(move || {
        let mut child = Command::new(executable)
            .arg("--exact")
            .arg(test_name)
            .arg("--nocapture")
            .env_clear()
            .env("SCARLETT_ANTHROPIC_LISTING_CHILD", "yes")
            .env("ANTHROPIC_BASE_URL", format!("http://{addr}/v1"))
            .env("ANTHROPIC_API_KEY", "synthetic")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        let deadline = Instant::now() + WAIT;
        loop {
            if child.try_wait()?.is_some() {
                return child.wait_with_output();
            }
            if Instant::now() >= deadline {
                child.kill()?;
                let _ = child.wait();
                return Err(std::io::Error::other("front-door child timed out"));
            }
            std::thread::sleep(Duration::from_millis(25));
        }
    })
    .await??;
    server.abort();
    let _ = server.await;
    assert!(
        output.status.success(),
        "child stdout: {}\nchild stderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let requests = requests.lock().unwrap();
    assert_eq!(
        requests.len(),
        6,
        "denied and unsupported requests must not reach the provider"
    );
    for index in [0, 2] {
        assert_eq!(requests[index]["tools"][0]["name"], "list-available-agents");
        assert_eq!(requests[index]["tool_choice"], json!({"type":"auto"}));
    }
    assert!(requests[5].get("tools").is_none());
    assert!(requests[5].get("tool_choice").is_none());
    for index in [1, 3] {
        let messages = requests[index]["messages"].as_array().unwrap();
        let call = messages
            .iter()
            .flat_map(|message| message["content"].as_array().into_iter().flatten())
            .find(|part| part["type"] == "tool_result")
            .unwrap();
        assert_eq!(call["tool_use_id"], "toolu_1");
        let result: Value = serde_json::from_str(call["content"].as_str().unwrap())?;
        assert!(
            result["agents"]
                .as_array()
                .is_some_and(|agents| agents.iter().any(|agent| agent["id"] == "code-agent"))
        );
    }
    Ok(())
}
