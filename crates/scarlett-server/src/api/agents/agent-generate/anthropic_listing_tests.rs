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
    DispatchRuntime, Feed, Original, agent_controller::test_support, router,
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
const MIXED_STREAM: &str = concat!(
    "data: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_multi\",\"content\":[],\"usage\":{\"input_tokens\":2}}}\n\n",
    "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
    "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"before\"}}\n\n",
    "data: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
    "data: {\"type\":\"content_block_start\",\"index\":1,\"content_block\":{\"type\":\"tool_use\",\"id\":\"toolu_a\",\"name\":\"list-available-agents\",\"input\":{}}}\n\n",
    "data: {\"type\":\"content_block_delta\",\"index\":1,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"{}\"}}\n\n",
    "data: {\"type\":\"content_block_stop\",\"index\":1}\n\n",
    "data: {\"type\":\"content_block_start\",\"index\":2,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
    "data: {\"type\":\"content_block_delta\",\"index\":2,\"delta\":{\"type\":\"text_delta\",\"text\":\"be\"}}\n\n",
    "data: {\"type\":\"content_block_delta\",\"index\":2,\"delta\":{\"type\":\"text_delta\",\"text\":\"tween\"}}\n\n",
    "data: {\"type\":\"content_block_stop\",\"index\":2}\n\n",
    "data: {\"type\":\"content_block_start\",\"index\":3,\"content_block\":{\"type\":\"tool_use\",\"id\":\"toolu_b\",\"name\":\"list-available-workflows\",\"input\":{}}}\n\n",
    "data: {\"type\":\"content_block_delta\",\"index\":3,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"{}\"}}\n\n",
    "data: {\"type\":\"content_block_stop\",\"index\":3}\n\n",
    "data: {\"type\":\"content_block_start\",\"index\":4,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
    "data: {\"type\":\"content_block_delta\",\"index\":4,\"delta\":{\"type\":\"text_delta\",\"text\":\"after\"}}\n\n",
    "data: {\"type\":\"content_block_stop\",\"index\":4}\n\n",
    "data: {\"type\":\"message_delta\",\"usage\":{\"output_tokens\":7},\"delta\":{\"stop_reason\":\"tool_use\"}}\n\n",
    "data: {\"type\":\"message_stop\"}\n\n"
);
const EMPTY_STREAM: &str = concat!(
    "data: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_empty\",\"content\":[],\"usage\":{\"input_tokens\":2}}}\n\n",
    "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"tool_use\",\"id\":\"toolu_c\",\"name\":\"list-available-agents\",\"input\":{}}}\n\n",
    "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"{}\"}}\n\n",
    "data: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
    "data: {\"type\":\"content_block_start\",\"index\":1,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
    "data: {\"type\":\"content_block_stop\",\"index\":1}\n\n",
    "data: {\"type\":\"content_block_start\",\"index\":2,\"content_block\":{\"type\":\"tool_use\",\"id\":\"toolu_d\",\"name\":\"list-available-workflows\",\"input\":{}}}\n\n",
    "data: {\"type\":\"content_block_delta\",\"index\":2,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"{}\"}}\n\n",
    "data: {\"type\":\"content_block_stop\",\"index\":2}\n\n",
    "data: {\"type\":\"message_delta\",\"usage\":{\"output_tokens\":7},\"delta\":{\"stop_reason\":\"tool_use\"}}\n\n",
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

fn assert_listing(name: &str, result: &Value) {
    match name {
        "list-available-tools" => {
            let tools = result["tools"].as_array().expect("tools are listed");
            assert!(tools.iter().any(|tool| {
                tool["id"] == "list-available-agents"
                    && tool["description"].is_string()
                    && tool["inputSchema"].is_object()
            }));
        }
        "list-available-classifiers" => assert_eq!(result, &json!({"classifiers": []})),
        _ => panic!("unsupported listing tool {name}"),
    }
}

async fn child() -> TestResult {
    if std::env::var_os("SCARLETT_OPENAI_LISTING_CHILD").is_some() {
        return openai_child().await;
    }
    let storage = test_support::storage_at(&std::env::var("SCARLETT_LISTING_DB")?);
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
    let server = tokio::spawn(async move { axum::serve(listener, app.layer(axum::Extension(crate::connection_metadata::loopback()))).await });
    let client = rig_reqwest::reqwest::Client::builder()
        .default_headers(axum::http::HeaderMap::from_iter([
            (axum::http::header::ORIGIN, axum::http::HeaderValue::from_str(&format!("http://{addr}"))?),
            (axum::http::HeaderName::from_static("x-scarlett-project"), axum::http::HeaderValue::from_static("00000000-0000-4000-8000-000000000001")),
        ]))
        .no_proxy()
        .build()?;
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
    let terminal = events.last().ok_or_else(|| std::io::Error::other("missing stream completion"))?;
    assert_eq!(terminal["type"], "finish");
    assert_eq!(terminal["payload"]["stopCause"], "model_finished");
    assert_eq!(events.iter().filter(|event| event["type"] == "finish").count(), 1);
    assert_eq!(text.lines().filter(|line| *line == "data: [DONE]").count(), 1);
    assert!(text.ends_with("data: [DONE]\n\n"));
    let saved=client.post(format!("http://{addr}/api/stored/workflows"))
        .header(header::CONTENT_TYPE,"application/json")
        .body(json!({"id":"discovered-at-runtime","inputSchema":{"type":"object"},"outputSchema":{"type":"object"},"graph":[{"type":"sleep","id":"wait","duration":1}]}).to_string())
        .send().await?;
    assert_eq!(saved.status(), StatusCode::OK);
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
    let mixed = json!({"messages":[{"role":"user","content":"List agents and workflows."}],"model":"anthropic/claude-sonnet-4-5","activeTools":["list-available-agents","list-available-workflows"]});
    let response = timeout(
        WAIT,
        client
            .post(&url)
            .header(header::CONTENT_TYPE, "application/json")
            .body(mixed.to_string())
            .send(),
    )
    .await??;
    assert_eq!(response.status(), StatusCode::OK);
    let text = timeout(WAIT, response.text()).await??;
    let events = parse_events(&text)?;
    assert!(events.iter().any(|event| event["type"] == "finish"));
    let step = events
        .iter()
        .find(|event| event["type"] == "step-finish")
        .unwrap();
    let parts = step["payload"]["output"]["steps"][0]["content"]
        .as_array()
        .unwrap();
    assert_eq!(
        parts
            .iter()
            .map(|part| part["type"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["text", "tool-call", "text", "tool-call", "text"]
    );
    assert_eq!(parts[0]["text"], "before");
    assert_eq!(parts[2]["text"], "between");
    assert_eq!(parts[4]["text"], "after");
    let response = timeout(
        WAIT,
        client
            .post(&url)
            .header(header::CONTENT_TYPE, "application/json")
            .body(mixed.to_string())
            .send(),
    )
    .await??;
    assert_eq!(response.status(), StatusCode::OK);
    let text = timeout(WAIT, response.text()).await??;
    let events = parse_events(&text)?;
    assert_eq!(
        events
            .iter()
            .filter(|event| event["type"] == "step-finish")
            .count(),
        3
    );
    assert!(events.iter().any(|event| event["type"] == "finish"));
    for name in ["list-available-tools", "list-available-classifiers"] {
        let listed = json!({
            "messages":[{"role":"user","content":"List this catalog."}],
            "model":"anthropic/claude-sonnet-4-5",
            "activeTools":[name]
        });
        let response = timeout(
            WAIT,
            client
                .post(&url)
                .header(header::CONTENT_TYPE, "application/json")
                .body(listed.to_string())
                .send(),
        )
        .await??;
        assert_eq!(response.status(), StatusCode::OK);
        let events = parse_events(&timeout(WAIT, response.text()).await??)?;
        let result = events
            .iter()
            .find(|event| event["type"] == "tool-result")
            .map(|event| &event["payload"]["result"])
            .unwrap();
        assert_listing(name, result);
        assert!(events.iter().any(|event| event["type"] == "finish"));
    }
    server.abort();
    let _ = server.await;
    Ok(())
}

async fn openai_child() -> TestResult {
    let storage = test_support::storage_at(&std::env::var("SCARLETT_LISTING_DB")?);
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
    let server = tokio::spawn(async move { axum::serve(listener, app.layer(axum::Extension(crate::connection_metadata::loopback()))).await });
    let client = rig_reqwest::reqwest::Client::builder()
        .default_headers(axum::http::HeaderMap::from_iter([
            (axum::http::header::ORIGIN, axum::http::HeaderValue::from_str(&format!("http://{addr}"))?),
            (axum::http::HeaderName::from_static("x-scarlett-project"), axum::http::HeaderValue::from_static("00000000-0000-4000-8000-000000000001")),
        ]))
        .no_proxy()
        .build()?;
    let response = timeout(WAIT, client.post(format!("http://{addr}/api/agents/workflow-builder/generate"))
        .header(header::CONTENT_TYPE, "application/json")
        .body(json!({"messages":[{"role":"user","content":"List available agents and tools."}],"model":"openai/gpt-4o-mini","activeTools":["list-available-agents","list-available-tools"]}).to_string()).send()).await??;
    let status = response.status();
    let body = timeout(WAIT, response.text()).await??;
    assert_eq!(status, StatusCode::OK, "OpenAI front door returned {body}");
    let body: Value = serde_json::from_str(&body)?;
    assert_eq!(body["text"], "Finished.");
    assert_eq!(body["toolCalls"].as_array().map(Vec::len), Some(2));
    assert_eq!(body["toolResults"].as_array().map(Vec::len), Some(2));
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
                    1 | 3 | 12 | 14 => (
                        StatusCode::OK,
                        [(header::CONTENT_TYPE, "text/event-stream")],
                        Body::from(match requests.len() {
                            12 => {
                                TOOL_STREAM.replace("list-available-agents", "list-available-tools")
                            }
                            14 => TOOL_STREAM
                                .replace("list-available-agents", "list-available-classifiers"),
                            _ => TOOL_STREAM.to_owned(),
                        }),
                    ),
                    2 | 6 | 8 | 11 | 13 | 15 => (
                        StatusCode::OK,
                        [(header::CONTENT_TYPE, "text/event-stream")],
                        Body::from(TEXT_STREAM),
                    ),
                    5 => (
                        StatusCode::OK,
                        [(header::CONTENT_TYPE, "text/event-stream")],
                        Body::from(TOOL_STREAM.replace("list-available-agents", "task_write")),
                    ),
                    7 | 9 => (
                        StatusCode::OK,
                        [(header::CONTENT_TYPE, "text/event-stream")],
                        Body::from(MIXED_STREAM),
                    ),
                    10 => (
                        StatusCode::OK,
                        [(header::CONTENT_TYPE, "text/event-stream")],
                        Body::from(EMPTY_STREAM),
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
    let fx = crate::units::observability_traces::delta_tests::fixture().await?;
    let database_url = fx.url.clone();
    let output = tokio::task::spawn_blocking(move || {
        let mut child = Command::new(executable)
            .arg("--exact")
            .arg(test_name)
            .arg("--nocapture")
            .env_clear()
            .env("SCARLETT_ANTHROPIC_LISTING_CHILD", "yes")
            .env("SCARLETT_LISTING_DB", database_url)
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
                let output = child.wait_with_output()?;
                return Err(std::io::Error::other(format!("front-door child timed out; stdout: {}; stderr: {}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr))));
            }
            std::thread::sleep(Duration::from_millis(25));
        }
    })
    .await??;
    assert!(
        output.status.success(),
        "child stdout: {}\nchild stderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    server.abort();
    let _ = server.await;
    let requests = requests.lock().unwrap();
    assert_eq!(
        requests.len(),
        15,
        "denied and unsupported requests must not reach the provider"
    );
    for index in [0, 2] {
        assert_eq!(requests[index]["tools"][0]["name"], "list-available-agents");
        assert_eq!(requests[index]["tool_choice"], json!({"type":"auto"}));
    }
    assert!(requests[5].get("tools").is_none());
    assert!(requests[5].get("tool_choice").is_none());
    for (index, name) in [
        (11, "list-available-tools"),
        (13, "list-available-classifiers"),
    ] {
        assert_eq!(requests[index]["tools"][0]["name"], name);
        assert_eq!(requests[index]["tool_choice"], json!({"type":"auto"}));
    }
    for (index, name) in [
        (12, "list-available-tools"),
        (14, "list-available-classifiers"),
    ] {
        let result = requests[index]["messages"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|message| message["content"].as_array().into_iter().flatten())
            .find(|part| part["type"] == "tool_result" && part["tool_use_id"] == "toolu_1")
            .unwrap();
        assert_listing(
            name,
            &serde_json::from_str::<Value>(result["content"].as_str().unwrap())?,
        );
    }
    let messages = requests[7]["messages"].as_array().unwrap();
    let assistant = &messages[messages.len() - 2];
    assert_eq!(assistant["role"], "assistant");
    assert_eq!(
        assistant["content"],
        json!([
            {"type":"text","text":"before"},
            {"type":"tool_use","id":"toolu_a","name":"list-available-agents","input":{}},
            {"type":"text","text":"between"},
            {"type":"tool_use","id":"toolu_b","name":"list-available-workflows","input":{}},
            {"type":"text","text":"after"}
        ])
    );
    assert_eq!(messages.last().unwrap()["role"], "user");
    let results = messages.last().unwrap()["content"].as_array().unwrap();
    assert_eq!(results.len(), 2);
    assert_eq!(results[0]["tool_use_id"], "toolu_a");
    assert_eq!(results[1]["tool_use_id"], "toolu_b");
    let live: Value = serde_json::from_str(
        results[1]["content"]
            .as_str()
            .ok_or("missing workflow listing")?,
    )?;
    assert!(
        live["workflows"]
            .as_array()
            .is_some_and(|flows| flows.iter().any(|w| w["id"] == "discovered-at-runtime")),
        "{live}"
    );
    let messages = requests[10]["messages"].as_array().unwrap();
    let assistant = &messages[messages.len() - 2];
    assert_eq!(
        assistant["content"],
        json!([
            {"type":"tool_use","id":"toolu_c","name":"list-available-agents","input":{}},
            {"type":"tool_use","id":"toolu_d","name":"list-available-workflows","input":{}}
        ])
    );
    let results = messages.last().unwrap()["content"].as_array().unwrap();
    assert_eq!(results.len(), 2);
    assert_eq!(results[0]["tool_use_id"], "toolu_c");
    assert_eq!(results[1]["tool_use_id"], "toolu_d");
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

#[tokio::test]
async fn openai_listing_front_door_preserves_multi_tool_order() -> TestResult {
    if std::env::var_os("SCARLETT_ANTHROPIC_LISTING_CHILD").is_some() {
        return child().await;
    }
    let provider_requests = Arc::new(Mutex::new(Vec::<Value>::new()));
    let captured = Arc::clone(&provider_requests);
    let provider = Router::new().route("/v1/responses", post(move |Json(body): Json<Value>| {
        let captured = Arc::clone(&captured);
        async move {
            let mut requests = captured.lock().unwrap();
            requests.push(body);
            match requests.len() {
                1 => Json(json!({"id":"tool_response","output":[
                    {"type":"function_call","id":"fc_1","call_id":"call_1","name":"list-available-agents","arguments":"{}"},
                    {"type":"function_call","id":"fc_2","call_id":"call_2","name":"list-available-tools","arguments":"{}"}
                ]})),
                _ => Json(json!({"id":"response","output":[{"type":"message","id":"message","role":"assistant","content":[{"type":"output_text","text":"Finished."}]}]}))
            }
        }
    }));
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let server = tokio::spawn(async move { axum::serve(listener, provider).await });
    let executable = std::env::current_exe()?;
    let test_name = format!(
        "{}::openai_listing_front_door_preserves_multi_tool_order",
        module_path!().split_once("::").unwrap().1
    );
    let fx = crate::units::observability_traces::delta_tests::fixture().await?;
    let database_url = fx.url.clone();
    let output = tokio::task::spawn_blocking(move || {
        let mut child = Command::new(executable)
            .arg("--exact")
            .arg(test_name)
            .arg("--nocapture")
            .env_clear()
            .env("SCARLETT_ANTHROPIC_LISTING_CHILD", "yes")
            .env("SCARLETT_OPENAI_LISTING_CHILD", "yes")
            .env("SCARLETT_LISTING_DB", database_url)
            .env("OPENAI_BASE_URL", format!("http://{addr}/v1"))
            .env("OPENAI_API_KEY", "synthetic")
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
                let output = child.wait_with_output()?;
                return Err(std::io::Error::other(format!("OpenAI child timed out; stdout: {}; stderr: {}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr))));
            }
            std::thread::sleep(Duration::from_millis(25));
        }
    })
    .await??;
    assert!(
        output.status.success(),
        "OpenAI child stdout: {}\nOpenAI child stderr: {}\nprovider requests: {:?}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
        *provider_requests.lock().unwrap()
    );
    server.abort();
    let _ = server.await;
    let provider_requests = provider_requests.lock().unwrap();
    assert_eq!(provider_requests.len(), 2);
    let continuation = provider_requests[1]["input"].as_array().unwrap();
    let pairs = continuation
        .iter()
        .filter(|item| item["type"] == "function_call" || item["type"] == "function_call_output")
        .collect::<Vec<_>>();
    assert_eq!(pairs.len(), 4);
    assert_eq!(pairs[0]["type"], "function_call");
    assert_eq!(pairs[0]["call_id"], "call_1");
    assert_eq!(pairs[1]["type"], "function_call_output");
    assert_eq!(pairs[1]["call_id"], "call_1");
    assert_eq!(pairs[2]["type"], "function_call");
    assert_eq!(pairs[2]["call_id"], "call_2");
    assert_eq!(pairs[3]["type"], "function_call_output");
    assert_eq!(pairs[3]["call_id"], "call_2");
    Ok(())
}
