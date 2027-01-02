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
const OPAQUE_RUN_ID: &str = "opaque / run ?#42";
const SYNTHETIC_KEY: &str = "synthetic-loopback-key";
const CHILD_ENV: &str = "SCARLETT_GENERATE_RUN_ID_CHILD";
const TEST_NAME: &str = "generate_run_id_front_door_preserves_opaque_ids_over_sse";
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
    "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"Synthetic reply.\"}}\n\n",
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

async fn stream(
    client: &rig_reqwest::reqwest::Client,
    url: &str,
    body: &Value,
) -> Result<String, Box<dyn std::error::Error>> {
    let response = timeout(
        WAIT,
        client
            .post(url)
            .header(header::CONTENT_TYPE, "application/json")
            .body(body.to_string())
            .send(),
    )
    .await??;
    let status = response.status();
    let text = timeout(WAIT, response.text()).await??;
    assert_eq!(status, StatusCode::OK, "stream failed: {text}");
    Ok(text)
}

async fn child() -> TestResult {
    let storage = test_support::storage_at(&std::env::var("SCARLETT_STREAM_DB")?);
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

    // An opaque supplied runId survives byte-for-byte through every relayed SSE
    // event of the generated stream, including tool continuation.
    let opaque = json!({
        "messages":[{"role":"user","content":"List available agents."}],
        "model":"anthropic/claude-sonnet-4-5",
        "activeTools":["list-available-agents"],
        "runId":OPAQUE_RUN_ID,
    });
    let text = stream(&client, &url, &opaque).await?;
    let events = parse_events(&text)?;
    assert!(
        !events.is_empty(),
        "synthetic provider produced events: {text}"
    );
    assert!(
        events.iter().all(|event| event["runId"] == OPAQUE_RUN_ID),
        "every relayed event carries the supplied opaque runId: {text}"
    );
    assert!(
        events
            .iter()
            .any(|event| event["type"] == "start" && event["payload"]["id"] == "workflow-builder")
    );
    assert!(events.iter().any(|event| event["type"] == "tool-call"
        && event["payload"]["toolName"] == "list-available-agents"
        && event["payload"]["toolCallId"] == "toolu_1"));
    assert!(events.iter().any(|event| event["type"] == "tool-result"));
    assert!(events.iter().any(
        |event| event["type"] == "text-delta" && event["payload"]["text"] == "Synthetic reply."
    ));
    assert!(events.iter().any(|event| event["type"] == "finish"));
    assert!(text.ends_with("data: [DONE]\n\n"));

    // An empty supplied runId is preserved as the empty string.
    let empty = json!({
        "messages":[{"role":"user","content":"Say hello."}],
        "model":"anthropic/claude-sonnet-4-5",
        "activeTools":["list-available-agents"],
        "runId":"",
    });
    let text = stream(&client, &url, &empty).await?;
    let events = parse_events(&text)?;
    assert!(
        !events.is_empty(),
        "empty runId stream produced events: {text}"
    );
    assert!(
        events.iter().all(|event| event["runId"] == ""),
        "empty runId preserved verbatim: {text}"
    );
    assert!(events.iter().any(|event| event["type"] == "finish"));

    // Omitted runIds gain a fresh UUID that is stable across one response's events
    // and distinct between responses.
    let omitted = json!({
        "messages":[{"role":"user","content":"Say hello."}],
        "model":"anthropic/claude-sonnet-4-5",
        "activeTools":["list-available-agents"],
    });
    let text = stream(&client, &url, &omitted).await?;
    let events = parse_events(&text)?;
    assert!(
        !events.is_empty(),
        "omitted runId stream produced events: {text}"
    );
    let generated = events[0]["runId"]
        .as_str()
        .expect("omitted runId generates a value on every event");
    assert!(
        uuid::Uuid::parse_str(generated).is_ok(),
        "generated runId is a UUID: {generated}"
    );
    assert!(
        events.iter().all(|event| event["runId"] == generated),
        "one generated runId is stable across the response: {text}"
    );
    assert_ne!(generated, OPAQUE_RUN_ID);
    assert!(!generated.is_empty());
    let text = stream(&client, &url, &omitted).await?;
    let events = parse_events(&text)?;
    assert!(!events.is_empty());
    let second = events[0]["runId"]
        .as_str()
        .expect("second omitted runId generates a value");
    assert_ne!(generated, second, "each omitted runId is fresh");
    assert!(uuid::Uuid::parse_str(second).is_ok());

    // A non-string runId is rejected with 400 before the provider is reached.
    let invalid = json!({
        "messages":[{"role":"user","content":"Say hello."}],
        "model":"anthropic/claude-sonnet-4-5",
        "runId":42,
    });
    let response = timeout(
        WAIT,
        client
            .post(&url)
            .header(header::CONTENT_TYPE, "application/json")
            .body(invalid.to_string())
            .send(),
    )
    .await??;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let body: Value = serde_json::from_str(&timeout(WAIT, response.text()).await??)?;
    assert_eq!(body["error"], "Invalid request body");
    assert_eq!(body["issues"][0]["field"], "runId");
    assert_eq!(
        body["issues"][0]["message"],
        "Invalid input: expected string, received number"
    );

    server.abort();
    let _ = server.await;
    Ok(())
}

#[tokio::test]
async fn generate_run_id_front_door_preserves_opaque_ids_over_sse() -> TestResult {
    if std::env::var_os(CHILD_ENV).is_some() {
        return child().await;
    }
    let requests = Arc::new(Mutex::new(Vec::<Value>::new()));
    let captured = Arc::clone(&requests);
    let keys = Arc::new(Mutex::new(Vec::<String>::new()));
    let key_capture = Arc::clone(&keys);
    let provider = Router::new().route(
        "/v1/messages",
        post(move |headers: HeaderMap, Json(body): Json<Value>| {
            let captured = Arc::clone(&captured);
            let key_capture = Arc::clone(&key_capture);
            async move {
                key_capture.lock().unwrap().push(
                    headers
                        .get("x-api-key")
                        .and_then(|value| value.to_str().ok())
                        .unwrap_or_default()
                        .to_owned(),
                );
                // A fresh turn starts with a tool call so the continuation path is
                // exercised; the follow-up carrying the tool_result completes with text.
                let response = if body.to_string().contains("tool_result") {
                    TEXT_STREAM
                } else {
                    TOOL_STREAM
                };
                let mut requests = captured.lock().unwrap();
                requests.push(body);
                (
                    StatusCode::OK,
                    [(header::CONTENT_TYPE, "text/event-stream")],
                    Body::from(response),
                )
            }
        }),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let server = tokio::spawn(async move { axum::serve(listener, provider).await });
    let executable = std::env::current_exe()?;
    let test_name = format!(
        "{}::{TEST_NAME}",
        module_path!().split_once("::").unwrap().1
    );
    let fx = crate::units::observability_traces::delta_tests::fixture().await?;
    let db_url = fx.url.clone();
    let output = tokio::task::spawn_blocking(move || {
        let mut child = Command::new(executable)
            .arg("--exact")
            .arg(test_name)
            .arg("--nocapture")
            .env_clear()
            .env(CHILD_ENV, "yes")
            .env("SCARLETT_STREAM_DB", db_url)
            .env("ANTHROPIC_BASE_URL", format!("http://{addr}/v1"))
            .env("ANTHROPIC_API_KEY", SYNTHETIC_KEY)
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
                return Err(std::io::Error::other(format!("run-id front-door child timed out; stdout: {}; stderr: {}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr))));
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
        8,
        "opaque tool run plus continuation, empty run plus continuation, two omitted runs plus continuations reach the provider; the 400 must not"
    );
    assert!(
        requests[0]["messages"]
            .as_array()
            .is_some_and(
                |messages| messages.iter().any(|message| message["role"] == "user"
                    && message["content"].as_array().is_some_and(|parts| parts
                        .iter()
                        .any(|part| part["text"] == "List available agents.")))
            ),
        "supplied prompt reached the loopback provider"
    );
    assert_eq!(requests[0]["tools"][0]["name"], "list-available-agents");
    let continuation = requests[1]["messages"]
        .as_array()
        .expect("continuation request carries messages");
    assert!(
        continuation.iter().any(|message| message["role"] == "user"
            && message["content"].as_array().is_some_and(|parts| parts
                .iter()
                .any(|part| part["type"] == "tool_result" && part["tool_use_id"] == "toolu_1"))),
        "tool result round-tripped through the provider"
    );
    drop(requests);
    for key in keys.lock().unwrap().iter() {
        assert_eq!(
            key, SYNTHETIC_KEY,
            "synthetic credential reached the loopback provider"
        );
    }
    Ok(())
}
