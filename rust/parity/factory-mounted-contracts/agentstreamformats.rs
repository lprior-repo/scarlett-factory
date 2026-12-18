use super::*;
use axum::{
    Json,
    body::Body,
    extract::State,
    http::header,
    response::{IntoResponse, Response},
    routing::post,
};
use std::sync::{Arc, Mutex};

const MODEL: &str = "openai/gpt-4o-mini";
const ANSWER: &str = "legacy stream answer";
const FAILED: &str = concat!(
    "data: {\"type\":\"response.failed\",\"response\":{\"id\":\"response-1\",\"status\":\"failed\",\"error\":{\"message\":\"provider secret must not escape\"}}}\n\n"
);
const OUTPUT_ONLY: &str = "data: {\"type\":\"response.output_text.delta\",\"item_id\":\"message-1\",\"delta\":\"legacy stream answer\"}\n\n";
const COMPLETE: &str = concat!(
    "data: {\"type\":\"response.output_text.delta\",\"item_id\":\"message-1\",\"delta\":\"legacy \"}\n\n",
    "data: {\"type\":\"response.output_text.delta\",\"item_id\":\"message-1\",\"delta\":\"stream answer\"}\n\n",
    "data: {\"type\":\"response.completed\",\"response\":{\"id\":\"response-1\",\"status\":\"completed\",\"output\":[{\"id\":\"message-1\",\"type\":\"message\",\"role\":\"assistant\",\"content\":[{\"type\":\"output_text\",\"text\":\"legacy stream answer\"}]}],\"usage\":{\"input_tokens\":2,\"output_tokens\":4,\"total_tokens\":6}}}\n\n"
);
const CRLF: &str = "data: {\"type\":\"response.output_text.delta\",\"item_id\":\"message-1\",\"delta\":\"legacy \"}\r\n\r\ndata: {\"type\":\"response.output_text.delta\",\"item_id\":\"message-1\",\"delta\":\"stream answer\"}\r\n\r\ndata: {\"type\":\"response.completed\",\"response\":{\"id\":\"response-1\",\"status\":\"completed\",\"output\":[{\"id\":\"message-1\",\"type\":\"message\",\"role\":\"assistant\",\"content\":[{\"type\":\"output_text\",\"text\":\"legacy stream answer\"}]}],\"usage\":{\"input_tokens\":2,\"output_tokens\":4,\"total_tokens\":6}}}\r\n\r\n";

#[derive(Clone)]
struct ProviderState {
    requests: Arc<Mutex<Vec<Value>>>,
    stream_body: &'static str,
}

async fn provider_response(
    State(state): State<ProviderState>,
    Json(request): Json<Value>,
) -> Response {
    state
        .requests
        .lock()
        .expect("request capture lock")
        .push(request.clone());
    if request["stream"] == true {
        return Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, "text/event-stream")
            .body(Body::from(state.stream_body))
            .expect("stream provider response");
    }
    Json(json!({
        "id":"response-1",
        "status":"completed",
        "output":[{"id":"message-1","type":"message","role":"assistant",
            "content":[{"type":"output_text","text":ANSWER}]}],
        "usage":{"input_tokens":2,"output_tokens":4,"total_tokens":6}
    }))
    .into_response()
}

async fn provider_with_stream(
    stream_body: &'static str,
) -> TestResult<(String, Arc<Mutex<Vec<Value>>>, tokio::task::JoinHandle<()>)> {
    let requests = Arc::new(Mutex::new(Vec::new()));
    let app = Router::new()
        .route("/v1/responses", post(provider_response))
        .with_state(ProviderState {
            requests: Arc::clone(&requests),
            stream_body,
        });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}/v1", listener.local_addr()?);
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok((base, requests, server))
}

async fn provider() -> TestResult<(String, Arc<Mutex<Vec<Value>>>, tokio::task::JoinHandle<()>)> {
    provider_with_stream(COMPLETE).await
}

fn routed(router: Router, base: String) -> Router {
    router.layer(axum::Extension(
        crate::units::factory_mastra_api_agent_generate::ProviderEndpointOverride {
            base,
            key: "mounted-format-test-key".to_owned(),
        },
    ))
}

fn execution_body() -> Value {
    json!({
        "messages":[{"role":"user","content":"legacy request"}],
        "model":MODEL,
        "activeTools":[]
    })
}

#[tokio::test]
async fn sdk_generate_uses_the_native_generation_result_and_provider_request() -> TestResult {
    let fx = fixture().await?;
    let (base, requests, server) = provider().await?;
    let router = routed(router_for(&fx).await?, base);
    let (status, result) = send(
        &router,
        Method::POST,
        "/api/agents/workflow-builder/generate-legacy",
        Some(json!({"messages":"legacy request","model":MODEL,"activeTools":[],"system":"format instructions","context":[{"role":"user","content":"earlier turn"}]})),
    )
    .await?;
    server.abort();
    assert_eq!(status, StatusCode::OK, "{result}");
    assert_eq!(result["text"], ANSWER, "{result}");
    let captured = requests.lock().expect("request capture lock");
    assert_eq!(captured.len(), 1);
    assert_eq!(captured[0]["model"], "gpt-4o-mini");
    assert_ne!(captured[0]["stream"], true);
    let input = captured[0]["input"].to_string();
    assert!(input.contains("earlier turn"));
    assert!(input.contains("legacy request"));
    assert!(captured[0].to_string().contains("format instructions"));
    Ok(())
}

#[tokio::test]
async fn sdk_stream_uses_native_generation_and_ai_sdk_data_stream_framing() -> TestResult {
    let fx = fixture().await?;
    let (base, requests, server) = provider().await?;
    let router = routed(router_for(&fx).await?, base);
    let (status, headers, bytes) = raw(
        &router,
        Method::POST,
        "/api/agents/workflow-builder/stream-legacy",
        Some(execution_body()),
    )
    .await?;
    server.abort();
    assert_eq!(
        status,
        StatusCode::OK,
        "{}",
        String::from_utf8_lossy(&bytes)
    );
    let stream = String::from_utf8(bytes.to_vec())?;
    assert_eq!(
        headers
            .get(header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok()),
        Some("text/plain; charset=utf-8")
    );
    assert_eq!(
        headers
            .get("x-vercel-ai-data-stream")
            .and_then(|value| value.to_str().ok()),
        Some("v1")
    );
    let records = stream.lines().collect::<Vec<_>>();
    assert!(records.len() >= 4, "{stream}");
    let record = |index: usize, kind: &str| -> TestResult<Value> {
        let (prefix, data) = records[index]
            .split_once(':')
            .ok_or("missing stream prefix")?;
        assert_eq!(prefix, kind, "{stream}");
        Ok(serde_json::from_str(data)?)
    };
    assert_eq!(
        record(0, "f")?["messageId"],
        "00000000-0000-4000-8000-000000000000"
    );
    let answer = (1..records.len() - 2)
        .map(|index| {
            record(index, "0")?
                .as_str()
                .map(str::to_owned)
                .ok_or_else(|| "non-text delta".into())
        })
        .collect::<TestResult<String>>()?;
    assert_eq!(answer, ANSWER);
    let step = record(records.len() - 2, "e")?;
    assert_eq!(step["finishReason"], "stop");
    assert_eq!(step["usage"]["promptTokens"], 2);
    assert_eq!(step["usage"]["completionTokens"], 4);
    assert_eq!(step["usage"]["totalTokens"], Value::Null);
    assert_eq!(step["isContinued"], false);
    let finish = record(records.len() - 1, "d")?;
    assert_eq!(finish["finishReason"], "stop");
    assert_eq!(finish["usage"]["promptTokens"], 2);
    assert_eq!(finish["usage"]["completionTokens"], 4);
    assert_eq!(requests.lock().expect("request capture lock").len(), 1);
    Ok(())
}

#[tokio::test]
async fn sdk_stream_with_output_uses_the_native_text_stream_format() -> TestResult {
    let fx = fixture().await?;
    let (base, requests, server) = provider().await?;
    let router = routed(router_for(&fx).await?, base);
    let mut body = execution_body();
    body["output"] = json!({"type":"text"});
    let (status, headers, bytes) = raw(
        &router,
        Method::POST,
        "/api/agents/workflow-builder/stream-legacy",
        Some(body),
    )
    .await?;
    server.abort();
    assert_eq!(
        status,
        StatusCode::OK,
        "{}",
        String::from_utf8_lossy(&bytes)
    );
    assert_eq!(
        headers
            .get(header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok()),
        Some("text/plain; charset=utf-8")
    );
    assert_eq!(String::from_utf8(bytes.to_vec())?, ANSWER);
    assert!(headers.get("x-vercel-ai-data-stream").is_none());
    assert_eq!(requests.lock().expect("request capture lock").len(), 1);
    Ok(())
}

#[tokio::test]
async fn sdk_stream_returns_sanitized_ai_sdk_errors_from_the_shared_stream() -> TestResult {
    let fx = fixture().await?;
    let (base, requests, server) = provider_with_stream(FAILED).await?;
    let router = routed(router_for(&fx).await?, base);
    let (status, headers, bytes) = raw(
        &router,
        Method::POST,
        "/api/agents/workflow-builder/stream-legacy",
        Some(execution_body()),
    )
    .await?;
    server.abort();
    assert_eq!(
        status,
        StatusCode::OK,
        "{}",
        String::from_utf8_lossy(&bytes)
    );
    assert_eq!(
        headers
            .get("x-vercel-ai-data-stream")
            .and_then(|value| value.to_str().ok()),
        Some("v1")
    );
    let stream = String::from_utf8(bytes.to_vec())?;
    assert!(
        stream.contains("3:\"An error occurred while processing your request.\""),
        "{stream}"
    );
    assert!(!stream.contains("provider secret"), "{stream}");
    assert_eq!(requests.lock().expect("request capture lock").len(), 1);
    Ok(())
}

#[tokio::test]
async fn sdk_stream_handles_crlf_provider_frames() -> TestResult {
    let fx = fixture().await?;
    let (base, requests, server) = provider_with_stream(CRLF).await?;
    let router = routed(router_for(&fx).await?, base);
    let (status, _, bytes) = raw(
        &router,
        Method::POST,
        "/api/agents/workflow-builder/stream-legacy",
        Some(execution_body()),
    )
    .await?;
    server.abort();
    assert_eq!(
        status,
        StatusCode::OK,
        "{}",
        String::from_utf8_lossy(&bytes)
    );
    let stream = String::from_utf8(bytes.to_vec())?;
    let deltas = stream
        .lines()
        .filter_map(|line| line.strip_prefix("0:"))
        .map(serde_json::from_str::<String>)
        .collect::<Result<String, _>>()?;
    assert_eq!(deltas, ANSWER);
    assert_eq!(requests.lock().expect("request capture lock").len(), 1);
    Ok(())
}

#[tokio::test]
async fn sdk_stream_output_selection_uses_sdk_truthiness() -> TestResult {
    let fx = fixture().await?;
    let (base, requests, server) = provider_with_stream(OUTPUT_ONLY).await?;
    let router = routed(router_for(&fx).await?, base);
    let mut body = execution_body();
    body["output"] = Value::Bool(false);
    let (status, headers, bytes) = raw(
        &router,
        Method::POST,
        "/api/agents/workflow-builder/stream-legacy",
        Some(body),
    )
    .await?;
    server.abort();
    assert_eq!(
        status,
        StatusCode::OK,
        "{}",
        String::from_utf8_lossy(&bytes)
    );
    assert_eq!(
        headers
            .get("x-vercel-ai-data-stream")
            .and_then(|value| value.to_str().ok()),
        Some("v1")
    );
    let stream = String::from_utf8(bytes.to_vec())?;
    assert!(stream.contains("0:\"legacy stream answer\""), "{stream}");
    assert_eq!(requests.lock().expect("request capture lock").len(), 1);
    Ok(())
}

#[tokio::test]
async fn deprecated_ui_stream_routes_remain_deprecated_without_starting_generation() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    for path in [
        "/api/agents/workflow-builder/stream/ui",
        "/api/agents/workflow-builder/stream/vnext/ui",
    ] {
        let (status, body) = send(
            &router,
            Method::POST,
            path,
            Some(json!({"messages":[{"role":"user","content":"do not generate"}]})),
        )
        .await?;
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{path}: {body}");
        assert_eq!(
            body,
            json!({"error":"This endpoint is deprecated. Please use the @mastra/ai-sdk package to for uiMessage transformations"}),
            "{path}: {body}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn incomplete_memory_scope_is_rejected_before_provider_dispatch() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    for (route, key) in [
        ("generate-legacy", "resourceId"),
        ("stream-legacy", "threadId"),
        ("generate-legacy", "resourceid"),
    ] {
        let mut body = execution_body();
        body[key] = json!("orphan");
        let (status, value) = send(
            &router,
            Method::POST,
            &format!("/api/agents/workflow-builder/{route}"),
            Some(body),
        )
        .await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{value}");
        assert_eq!(
            value["error"],
            "Both threadId or resourceId must be provided"
        );
    }
    Ok(())
}
