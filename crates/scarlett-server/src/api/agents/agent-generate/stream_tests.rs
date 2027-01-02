use std::{
    convert::Infallible,
    process::{Command, Stdio},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use axum::{Json, Router, body::to_bytes, routing::post};
use scarlett_runtime::turn::{
    provider::WireRequest,
    rig_http::{RigHttp, StreamReply},
};
use tokio::{net::TcpListener, sync::Notify, task::JoinSet, time::timeout};

use super::*;

const WAIT: Duration = Duration::from_secs(5);
const OPENAI_DELTA: &str = concat!(
    ": heartbeat\r\n\r\n",
    "event: response.output_text.delta\r\n",
    "data: {\"type\":\"response.output_text.delta\",\r\n",
    "data: \"item_id\":\"msg_1\",\"delta\":\"hé\"}\r\n\r\n",
);
const OPENAI_END: &str = concat!(
    "data: {\"type\":\"response.output_text.delta\",\"item_id\":\"msg_1\",\"delta\":\"llo\"}\n\n",
    "data: {\"type\":\"response.completed\",\"response\":{\"id\":\"resp_1\",\"output\":[{\"id\":\"msg_1\",\"content\":[{\"type\":\"output_text\",\"text\":\"héllo\"}]}]}}\n\n",
);
const OPENAI_ZERO_USAGE_END: &str = concat!(
    "data: {\"type\":\"response.output_text.delta\",\"item_id\":\"msg_1\",\"delta\":\"llo\"}\n\n",
    "data: {\"type\":\"response.completed\",\"response\":{\"id\":\"resp_1\",\"output\":[{\"id\":\"msg_1\",\"content\":[{\"type\":\"output_text\",\"text\":\"héllo\"}]}],\"usage\":{\"input_tokens\":0,\"output_tokens\":0,\"total_tokens\":0}}}\n\n",
);
const ANTHROPIC_DELTA: &str = concat!(
    "data: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_2\",\"content\":[],\"usage\":{\"input_tokens\":2}}}\n\n",
    "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"hé\"}}\n\n",
);
const ANTHROPIC_END: &str = concat!(
    "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"llo\"}}\n\n",
    "data: {\"type\":\"message_delta\",\"usage\":{\"output_tokens\":7},\"delta\":{\"stop_reason\":\"end_turn\"}}\n\n",
    "data: {\"type\":\"message_stop\"}\n\n",
);
const MISTRAL_DELTA: &str = concat!(
    "data: {\"object\":\"chat.completion.chunk\",\"id\":\"cmpl_1\",\"model\":\"mistral-small-latest\",\"created\":1700000000,\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\"},\"finish_reason\":null}]}\n\n",
    "data: {\"object\":\"chat.completion.chunk\",\"id\":\"cmpl_1\",\"model\":\"mistral-small-latest\",\"created\":1700000000,\"choices\":[{\"index\":0,\"delta\":{\"content\":\"hé\"},\"finish_reason\":null}]}\n\n",
);
const MISTRAL_END: &str = concat!(
    "data: {\"object\":\"chat.completion.chunk\",\"id\":\"cmpl_1\",\"model\":\"mistral-small-latest\",\"created\":1700000000,\"choices\":[{\"index\":0,\"delta\":{\"content\":\"llo\"},\"finish_reason\":null}]}\n\n",
    "data: {\"object\":\"chat.completion.chunk\",\"id\":\"cmpl_1\",\"model\":\"mistral-small-latest\",\"created\":1700000000,\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
    "data: {\"object\":\"chat.completion.chunk\",\"id\":\"cmpl_1\",\"model\":\"mistral-small-latest\",\"choices\":[],\"usage\":{\"prompt_tokens\":4,\"completion_tokens\":2,\"total_tokens\":6}}\n\n",
    "data: [DONE]\n\n",
);

type TestResult = Result<(), Box<dyn std::error::Error>>;

async fn gated_provider(
    prefix: &'static str,
    suffix: &'static str,
    keep_open: bool,
) -> Result<(StreamReply, Arc<Notify>, JoinSet<()>), Box<dyn std::error::Error>> {
    let bytes = prefix.as_bytes();
    let split = prefix
        .find('é')
        .map_or(bytes.len() / 2, |offset| offset + 1);
    let (head, rest) = bytes.split_at(split);
    let release = Arc::new(Notify::new());
    let gate = Arc::clone(&release);
    let app = Router::new().route(
        "/v1/fixture",
        post(move || {
            let gate = Arc::clone(&gate);
            async move {
                let first = stream::iter(
                    [head, rest].map(|bytes| Ok::<_, Infallible>(Bytes::from_static(bytes))),
                );
                let terminal = stream::once(async move {
                    gate.notified().await;
                    Ok(Bytes::from_static(suffix.as_bytes()))
                });
                let after = stream::poll_fn(move |_| {
                    if keep_open {
                        std::task::Poll::Pending
                    } else {
                        std::task::Poll::Ready(None)
                    }
                });
                (
                    [(header::CONTENT_TYPE, "text/event-stream")],
                    Body::from_stream(first.chain(terminal).chain(after)),
                )
            }
        }),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let mut tasks = JoinSet::new();
    tasks.spawn(async move {
        axum::serve(listener, app).await.expect("local test server");
    });
    let http = RigHttp::new(format!("http://{addr}/v1"))?;
    let wire = WireRequest {
        path: "/fixture".to_owned(),
        headers: Default::default(),
        body: json!({"stream": true}),
    };
    let response = timeout(WAIT, http.send_stream(&wire)).await??;
    assert_eq!(response.status, 200);
    Ok((response, release, tasks))
}

fn events(bytes: &[u8]) -> Result<Vec<Value>, Box<dyn std::error::Error>> {
    let events = std::str::from_utf8(bytes)?
        .lines()
        .filter_map(|line| line.strip_prefix("data: "))
        .filter(|line| *line != "[DONE]")
        .map(serde_json::from_str)
        .collect::<Result<_, _>>()?;
    Ok(events)
}

async fn test_relay(
    provider: AgentProvider,
    upstream: StreamReply,
) -> Result<axum::response::Response, tokio::time::error::Elapsed> {
    timeout(
        WAIT,
        relay(RelayInput {
            provider,
            upstream: Some(upstream),
            approval: None,
            resume: None,
            agent_id: "agent",
            model_id: "model",
            turns: &[],
            headers: &HeaderMap::new(),
            retry: None,
            memory: None,
            subscription: None,
            journal: None,
            builder: None,
            structured_schema: None,
            run_id: "run-1",
            stop_when: None,
            on_suspended: None,
            events: None,
        }, None, None),
    )
    .await
}

#[tokio::test]
async fn interrupted_stream_retries_before_output_without_repeating_visible_text() -> TestResult {
    use std::sync::atomic::{AtomicUsize, Ordering};
    for partial in [false, true] {
        let calls = Arc::new(AtomicUsize::new(0));
        let count = calls.clone();
        let app = Router::new().route("/v1/fixture", post(move || {
            let count = count.clone();
            async move {
                let n = count.fetch_add(1, Ordering::SeqCst);
                let body = if n == 0 {
                    if partial { OPENAI_DELTA } else { ": heartbeat\n\n" }
                } else {
                    concat!(
                        "data: {\"type\":\"response.output_text.delta\",\"item_id\":\"msg_1\",\"delta\":\"hello\"}\n\n",
                        "data: {\"type\":\"response.completed\",\"response\":{\"id\":\"resp_1\",\"output\":[{\"id\":\"msg_1\",\"content\":[{\"type\":\"output_text\",\"text\":\"hello\"}]}]}}\n\n"
                    )
                };
                ([(header::CONTENT_TYPE, "text/event-stream")], body)
            }
        }));
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let address = listener.local_addr()?;
        let server = tokio::spawn(async move { let _ = axum::serve(listener, app).await; });
        let http = RigHttp::new(format!("http://{address}/v1"))?;
        let wire = WireRequest { path: "/fixture".into(), headers: Default::default(), body: json!({"stream":true}) };
        let upstream = http.send_stream(&wire).await?;
        let response = relay(RelayInput {
            provider: AgentProvider::Native(WireKind::OpenAi), upstream: Some(upstream),
            approval: None, resume: None, agent_id: "agent", model_id: "model", turns: &[],
            headers: &HeaderMap::new(), retry: Some((http, wire)), memory: None,
            subscription: None, journal: None, builder: None, structured_schema: None, run_id: "run-1", stop_when: None, on_suspended: None, events: None,
        }, None, None).await;
        let bytes = timeout(WAIT, to_bytes(response.into_body(), 64 * 1024)).await??;
        let result = events(&bytes)?;
        if partial {
            assert_eq!(calls.load(Ordering::SeqCst), 1);
            assert!(result.iter().any(|event| event["type"] == "error"));
        } else {
            assert_eq!(calls.load(Ordering::SeqCst), 2);
            assert!(result.iter().any(|event| event["type"] == "finish"));
            assert_eq!(result.iter().filter(|event| event["type"] == "text-delta").count(), 1);
        }
        server.abort();
    }
    Ok(())
}

#[tokio::test]
async fn interrupted_tool_input_is_not_replayed() -> TestResult {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let calls = Arc::new(AtomicUsize::new(0));
    let count = calls.clone();
    let app = Router::new().route("/v1/fixture", post(move || {
        let count = count.clone();
        async move {
            count.fetch_add(1, Ordering::SeqCst);
            ([(header::CONTENT_TYPE, "text/event-stream")], concat!(
                "data: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_1\",\"content\":[],\"usage\":{\"input_tokens\":2}}}\n\n",
                "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"tool_use\",\"id\":\"call_1\",\"name\":\"save-workflow\",\"input\":{}}}\n\n"
            ))
        }
    }));
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    let server = tokio::spawn(async move { let _ = axum::serve(listener, app).await; });
    let http = RigHttp::new(format!("http://{address}/v1"))?;
    let wire = WireRequest {
        path: "/fixture".into(),
        headers: Default::default(),
        body: json!({"stream":true,"tools":[{"name":"save-workflow"}]}),
    };
    let upstream = http.send_stream(&wire).await?;
    let response = relay(RelayInput {
        provider: AgentProvider::Native(WireKind::Anthropic), upstream: Some(upstream),
        approval: None, resume: None, agent_id: "agent", model_id: "model", turns: &[],
        headers: &HeaderMap::new(), retry: Some((http, wire)), memory: None,
            subscription: None, journal: None, builder: None, structured_schema: None, run_id: "run-1", stop_when: None, on_suspended: None, events: None,
    }, None, None).await;
    let bytes = timeout(WAIT, to_bytes(response.into_body(), 64 * 1024)).await??;
    let result = events(&bytes)?;
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(result.iter().filter(|event| event["type"] == "tool-call-input-streaming-start").count(), 1);
    assert!(result.iter().any(|event| event["type"] == "error"));
    server.abort();
    Ok(())
}

async fn stream_message_ids(
    response: axum::response::Response,
) -> Result<Vec<String>, Box<dyn std::error::Error>> {
    let bytes = to_bytes(response.into_body(), 64 * 1024).await?;
    Ok(events(&bytes)?
        .iter()
        .filter_map(|event| event.pointer("/payload/messageId").and_then(Value::as_str))
        .map(str::to_owned)
        .collect())
}

async fn generated_message_ids(
    provider: AgentProvider,
    prefix: &'static str,
    suffix: &'static str,
) -> Result<Vec<String>, Box<dyn std::error::Error>> {
    let (upstream, release, _server) = gated_provider(prefix, suffix, false).await?;
    release.notify_one();
    let response = test_relay(provider, upstream).await?;
    stream_message_ids(response).await
}

#[tokio::test]
async fn each_reply_gets_a_fresh_generated_message_id() -> TestResult {
    let first = generated_message_ids(
        AgentProvider::Native(WireKind::Anthropic),
        ANTHROPIC_DELTA,
        ANTHROPIC_END,
    )
    .await?;
    let second = generated_message_ids(
        AgentProvider::Native(WireKind::Anthropic),
        ANTHROPIC_DELTA,
        ANTHROPIC_END,
    )
    .await?;
    assert!(!first.is_empty());
    assert!(first.iter().all(|id| id.len() == 36));
    assert!(first.iter().all(|id| uuid::Uuid::parse_str(id).is_ok()));
    assert!(first.iter().all(|id| id == &first[0]));
    assert!(second.iter().all(|id| id == &second[0]));
    assert_ne!(first[0], second[0]);
    Ok(())
}

async fn check_stream(
    provider: AgentProvider,
    prefix: &'static str,
    suffix: &'static str,
    id: Option<&str>,
) -> TestResult {
    let (upstream, release, _server) = gated_provider(prefix, suffix, true).await?;
    let response = test_relay(provider, upstream).await?;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response.headers()[header::CONTENT_TYPE],
        "text/event-stream"
    );
    let mut body = response.into_body().into_data_stream();
    let first = timeout(WAIT, body.next())
        .await?
        .ok_or("missing first downstream chunk")??;
    let initial = events(&first)?;
    assert_eq!(
        initial
            .iter()
            .map(|event| &event["type"])
            .collect::<Vec<_>>(),
        ["start", "step-start", "text-start", "text-delta"]
    );
    let start_message = initial[0]["payload"]["messageId"]
        .as_str()
        .ok_or("start event is missing messageId")?;
    assert_eq!(initial[1]["payload"]["messageId"], json!(start_message));
    assert_eq!(initial[3]["payload"]["text"], "hé");
    let part_id = initial[2]["payload"]["id"]
        .as_str()
        .ok_or("missing text id")?;
    if let Some(id) = id {
        assert_eq!(part_id, id);
    } else {
        assert_eq!(part_id, start_message);
    }

    release.notify_one();
    let tail = timeout(WAIT, to_bytes(Body::from_stream(body), 64 * 1024)).await??;
    let terminal = events(&tail)?;
    assert_eq!(
        terminal
            .iter()
            .map(|event| &event["type"])
            .collect::<Vec<_>>(),
        ["text-delta", "text-end", "step-finish", "finish"]
    );
    assert_eq!(terminal[0]["payload"]["text"], "llo");
    assert_eq!(terminal[0]["payload"]["id"], json!(part_id));
    assert_eq!(terminal[1]["payload"]["id"], json!(part_id));
    for event in [&terminal[2], &terminal[3]] {
        assert_eq!(event["payload"]["messageId"], json!(start_message));
    }
    assert_eq!(terminal[3]["payload"]["output"]["text"], "héllo");
    assert_eq!(terminal[3]["payload"]["stopCause"], "model_finished");
    let usage = &terminal[2]["payload"]["output"]["usage"];
    match provider {
        AgentProvider::Native(WireKind::OpenAi) if suffix == OPENAI_END => {
            assert_eq!(usage, &json!({}), "absent usage must stay unreported");
        }
        AgentProvider::Native(WireKind::OpenAi) => {
            assert_eq!(usage["inputTokens"], json!(0));
            assert_eq!(usage["outputTokens"], json!(0));
            assert_eq!(usage["totalTokens"], json!(0));
        }
        AgentProvider::Native(WireKind::Anthropic) => {
            assert_eq!(usage["inputTokens"], json!(2));
            assert_eq!(usage["outputTokens"], json!(7));
            assert_eq!(usage["totalTokens"], json!(9));
        }
        AgentProvider::Chat(scarlett_runtime::turn::rig_boundary::ChatProvider::Mistral) => {
            assert_eq!(usage["totalTokens"], json!(6));
        }
        _ => {}
    }
    assert!(tail.ends_with(DONE.as_bytes()));
    Ok(())
}

#[tokio::test]
async fn openai_releases_text_before_eof() -> TestResult {
    check_stream(
        AgentProvider::Native(WireKind::OpenAi),
        OPENAI_DELTA,
        OPENAI_END,
        Some("msg_1"),
    )
    .await
}

#[tokio::test]
async fn openai_stream_measured_zero_usage_stays_reported() -> TestResult {
    check_stream(
        AgentProvider::Native(WireKind::OpenAi),
        OPENAI_DELTA,
        OPENAI_ZERO_USAGE_END,
        Some("msg_1"),
    )
    .await
}

#[tokio::test]
async fn anthropic_releases_text_before_eof() -> TestResult {
    check_stream(
        AgentProvider::Native(WireKind::Anthropic),
        ANTHROPIC_DELTA,
        ANTHROPIC_END,
        None,
    )
    .await
}

#[tokio::test]
async fn mistral_releases_chat_text_before_finish() -> TestResult {
    check_stream(
        AgentProvider::Chat(scarlett_runtime::turn::rig_boundary::ChatProvider::Mistral),
        MISTRAL_DELTA,
        MISTRAL_END,
        None,
    )
    .await
}

#[tokio::test]
async fn openai_eof_after_text_emits_error_not_finish() -> TestResult {
    let (upstream, release, _server) = gated_provider(OPENAI_DELTA, "", false).await?;
    let response = test_relay(WireKind::OpenAi.into(), upstream).await?;
    assert_eq!(response.status(), StatusCode::OK);
    release.notify_one();
    let bytes = timeout(WAIT, to_bytes(response.into_body(), 64 * 1024)).await??;
    let events = events(&bytes)?;
    assert_eq!(
        events.last().ok_or("missing terminal event")?["payload"]["error"]["message"],
        "Model provider response failed"
    );
    assert!(events.iter().all(|event| event["type"] != "finish"));
    assert!(bytes.ends_with(DONE.as_bytes()));
    Ok(())
}

#[tokio::test]
async fn openai_eof_before_output_preserves_bad_gateway() -> TestResult {
    let (upstream, release, _server) = gated_provider(": heartbeat\n\n", "", false).await?;
    release.notify_one();
    let response = test_relay(WireKind::OpenAi.into(), upstream).await?;
    assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
    let bytes = to_bytes(response.into_body(), 1024).await?;
    assert_eq!(serde_json::from_slice::<Value>(&bytes)?, json!({"error":"Model provider response failed"}));
    Ok(())
}

#[tokio::test]
async fn mistral_done_without_any_content_or_finish_reason_is_rejected() -> TestResult {
    check_invalid(
        AgentProvider::Chat(scarlett_runtime::turn::rig_boundary::ChatProvider::Mistral),
        "data: [DONE]\n\n",
    )
    .await
}

async fn check_invalid(provider: AgentProvider, prefix: &'static str) -> TestResult {
    let (upstream, release, _server) = gated_provider(prefix, "", false).await?;
    release.notify_one();
    let response = test_relay(provider, upstream).await?;
    assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
    let bytes = to_bytes(response.into_body(), 1024).await?;
    assert_eq!(
        serde_json::from_slice::<Value>(&bytes)?,
        json!({"error":"Invalid streaming response from model provider"})
    );
    Ok(())
}

const RESERVED_WAIT: Duration = Duration::from_secs(20);
const RESERVED_CHILD: &str = "SCARLETT_QUEUE_RESERVATION_CHILD";
const RESERVED_THREAD_ERROR: &str = "Thread is reserved for queued turns";
const RESERVED_EXPECTED_PROVIDER_HITS: usize = 4;
const RESERVED_UNARY_BODY: &str = r#"{"id":"msg_reserved","model":"claude-sonnet-4-5","role":"assistant","content":[{"type":"text","text":"Unary answer."}],"usage":{"input_tokens":2,"output_tokens":5},"stop_reason":"end_turn"}"#;
const RESERVED_SSE_BODY: &str = concat!(
    "data: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_reserved\",\"content\":[],\"usage\":{\"input_tokens\":2}}}\n\n",
    "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"Stream answer.\"}}\n\n",
    "data: {\"type\":\"message_delta\",\"usage\":{\"output_tokens\":7},\"delta\":{\"stop_reason\":\"end_turn\"}}\n\n",
    "data: {\"type\":\"message_stop\"}\n\n",
);

#[tokio::test]
async fn reserved_queue_threads_refuse_on_all_generate_mounts() -> TestResult {
    if std::env::var_os(RESERVED_CHILD).is_some() {
        return reserved_child().await;
    }
    let captured = Arc::new(Mutex::new(Vec::<Value>::new()));
    let provider_requests = Arc::clone(&captured);
    let provider = Router::new().route(
        "/v1/messages",
        post(move |headers: HeaderMap, Json(body): Json<Value>| {
            let captured = Arc::clone(&provider_requests);
            async move {
                assert_eq!(
                    headers
                        .get("x-api-key")
                        .and_then(|value| value.to_str().ok()),
                    Some("fixture-synthetic")
                );
                captured.lock().unwrap().push(body.clone());
                if body.get("stream").and_then(Value::as_bool) == Some(true) {
                    (
                        StatusCode::OK,
                        [(header::CONTENT_TYPE, "text/event-stream")],
                        RESERVED_SSE_BODY,
                    )
                } else {
                    (
                        StatusCode::OK,
                        [(header::CONTENT_TYPE, "application/json")],
                        RESERVED_UNARY_BODY,
                    )
                }
            }
        }),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let server = tokio::spawn(async move { axum::serve(listener, provider).await });
    let executable = std::env::current_exe()?;
    let test_name = format!(
        "{}::reserved_queue_threads_refuse_on_all_generate_mounts",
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
            .env(RESERVED_CHILD, "yes")
            .env("SCARLETT_STREAM_DB", db_url)
            .env("ANTHROPIC_BASE_URL", format!("http://{addr}/v1"))
            .env("ANTHROPIC_API_KEY", "fixture-synthetic")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        let deadline = Instant::now() + RESERVED_WAIT;
        loop {
            if child.try_wait()?.is_some() {
                return child.wait_with_output();
            }
            if Instant::now() >= deadline {
                child.kill()?;
                let output = child.wait_with_output()?;
                return Err(std::io::Error::other(format!("reserved-queue child timed out; stdout: {}; stderr: {}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr))));
            }
            std::thread::sleep(Duration::from_millis(25));
        }
    })
    .await??;
    server.abort();
    let _ = server.await;
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{stdout}{stderr}");
    assert!(stdout.contains("1 passed"), "{stdout}{stderr}");
    let hits = captured.lock().unwrap();
    assert_eq!(
        hits.len(),
        RESERVED_EXPECTED_PROVIDER_HITS,
        "{stdout}{stderr}"
    );
    for hit in hits.iter() {
        assert_eq!(hit["model"], json!("claude-sonnet-4-5"));
    }
    Ok(())
}

async fn reserved_child() -> TestResult {
    let storage = crate::units::agent_controller::test_support::storage_at(
        &std::env::var("SCARLETT_STREAM_DB")?,
    );
    let (_stop, shutdown_rx) = tokio::sync::watch::channel(false);
    let runtime = crate::units::DispatchRuntime::new(storage.pool.clone(), shutdown_rx);
    let app = crate::units::router(
        storage,
        Arc::new(crate::units::Feed::default()),
        Arc::new(Notify::new()),
        crate::units::Original::Disabled,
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
    let base = format!("http://{addr}");
    let refused = json!({"error": RESERVED_THREAD_ERROR});
    let model = json!("anthropic/claude-sonnet-4-5");
    let memory_body = |thread: &str| {
        json!({
            "messages": [{"role": "user", "content": "Reserve probe."}],
            "model": model,
            "activeTools": [],
            "memory": {"resource": "fixture-res", "thread": thread},
        })
    };
    for (path, body) in [
        (
            "/api/agents/workflow-builder/generate",
            memory_body("scarlett-queue:fixture-thread-1"),
        ),
        (
            "/api/agents/workflow-builder/generate",
            memory_body("scarlett-queue:not-a-canonical-uuid"),
        ),
        (
            "/api/agents/workflow-builder/stream",
            memory_body("scarlett-queue:"),
        ),
        (
            "/api/agents/workflow-builder/stream",
            memory_body("scarlett-queue:hp"),
        ),
        (
            "/api/agents/code-agent/generate",
            memory_body("scarlett-queue:code-agent-reserved"),
        ),
    ] {
        let (status, text) = reserved_post(&client, &base, path, &body.to_string()).await?;
        assert_eq!(status, StatusCode::CONFLICT, "{path}");
        assert_eq!(serde_json::from_str::<Value>(&text)?, refused, "{path}");
    }
    for path in [
        "/api/agents/workflow-builder/generate/vnext",
        "/api/agents/workflow-builder/stream/vnext",
    ] {
        let (status, _) = reserved_post(
            &client,
            &base,
            path,
            &memory_body("scarlett-queue:hp").to_string(),
        )
        .await?;
        assert_eq!(status, StatusCode::NOT_FOUND, "{path}");
    }
    for escaped in [
        r#"{"messages":[{"role":"user","content":"Escaped probe."}],"model":"anthropic/claude-sonnet-4-5","activeTools":[],"memory":{"resource":"fixture-res","thread":"scarlett\u002dqueue:esc-dash"}}"#,
        r#"{"messages":[{"role":"user","content":"Escaped probe."}],"model":"anthropic/claude-sonnet-4-5","activeTools":[],"memory":{"resource":"fixture-res","thread":"scarlett-queue\u003aesc-colon"}}"#,
    ] {
        let (status, text) = reserved_post(
            &client,
            &base,
            "/api/agents/workflow-builder/generate",
            escaped,
        )
        .await?;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(serde_json::from_str::<Value>(&text)?, refused);
    }
    let (status, text) = reserved_post(
        &client,
        &base,
        "/api/agents/workflow-builder/generate",
        &memory_body("fixture-plain-unary").to_string(),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{text}");
    assert!(text.contains("Unary answer."), "{text}");
    let (status, text) = reserved_post(
        &client,
        &base,
        "/api/agents/workflow-builder/generate",
        &memory_body("scarlett-queueX-near-miss").to_string(),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{text}");
    assert!(text.contains("Unary answer."), "{text}");
    let (status, content_type, text) = reserved_post_full(
        &client,
        &base,
        "/api/agents/workflow-builder/stream",
        &memory_body("fixture-plain-stream").to_string(),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{text}");
    assert_eq!(content_type.as_deref(), Some("text/event-stream"));
    assert!(text.contains("text-delta"), "{text}");
    assert!(text.ends_with("data: [DONE]\n\n"), "{text}");
    let unthreaded = json!({
        "messages": [{"role": "user", "content": "Reserve probe."}],
        "model": model,
        "activeTools": [],
    });
    let (status, text) = reserved_post(
        &client,
        &base,
        "/api/agents/workflow-builder/generate",
        &unthreaded.to_string(),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{text}");
    assert!(text.contains("Unary answer."), "{text}");
    server.abort();
    let _ = server.await;
    Ok(())
}

async fn reserved_post(
    client: &rig_reqwest::reqwest::Client,
    base: &str,
    path: &str,
    body: &str,
) -> Result<(StatusCode, String), Box<dyn std::error::Error>> {
    let (status, _, text) = reserved_post_full(client, base, path, body).await?;
    Ok((status, text))
}

async fn reserved_post_full(
    client: &rig_reqwest::reqwest::Client,
    base: &str,
    path: &str,
    body: &str,
) -> Result<(StatusCode, Option<String>, String), Box<dyn std::error::Error>> {
    let response = timeout(
        RESERVED_WAIT,
        client
            .post(format!("{base}{path}"))
            .header(header::CONTENT_TYPE, "application/json")
            .body(body.to_owned())
            .send(),
    )
    .await??;
    let status = response.status();
    let content_type = response
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned);
    let text = timeout(RESERVED_WAIT, response.text()).await??;
    Ok((status, content_type, text))
}
