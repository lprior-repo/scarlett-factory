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
        crate::units::factory_scarlett_api_agent_generate::ProviderEndpointOverride {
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
async fn incomplete_memory_scope_is_rejected_before_provider_dispatch() -> TestResult {
    let fx = fixture().await?;
    let (base, requests, server) = provider().await?;
    let router = routed(router_for(&fx).await?, base);
    for (route, key) in [
        ("generate", "resourceId"),
        ("stream", "threadId"),
        ("generate", "resourceid"),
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
    server.abort();
    assert!(requests.lock().expect("request capture lock").is_empty());
    Ok(())
}

#[tokio::test]
async fn native_code_agent_preserves_observational_memory_processor_error_and_status() -> TestResult
{
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let mut body = execution_body();
    body["memory"] = json!({"resource":"local"});
    let (status, value) = send(
        &router,
        Method::POST,
        "/api/agents/code-agent/generate",
        Some(body),
    )
    .await?;

    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{value}");
    assert_eq!(
        value["error"],
        concat!(
            "Processor workflow code-agent-output-processor failed with status: failed — ",
            "ObservationalMemory (scope: 'thread') requires a threadId, but native generation ",
            "received no memory.thread value. Provide a valid memory.thread and memory.resource ",
            "in the request.; step processor:observational-memory: ",
            "ObservationalMemory (scope: 'thread') requires a threadId, but native generation ",
            "received no memory.thread value. Provide a valid memory.thread and memory.resource ",
            "in the request."
        ),
        "{value}"
    );
    Ok(())
}

#[tokio::test]
async fn instructions_enhance_validates_required_strings_before_no_model_response() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let path = "/api/agents/workflow-builder/instructions/enhance";

    let (status, invalid) = send(
        &router,
        Method::POST,
        path,
        Some(json!({"instructions":"Be precise.","comment":null})),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(invalid["error"], "Invalid request body");
    assert_eq!(invalid["issues"][0]["field"], "comment");
    assert_eq!(
        invalid["issues"][0]["message"],
        "Invalid input: expected string, received null"
    );

    let (status, valid) = send(
        &router,
        Method::POST,
        path,
        Some(json!({"instructions":"Be precise.","comment":"Make it clearer."})),
    )
    .await?;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(
        valid["error"],
        "No model available: this run started without a controller session context, so no model selection could be resolved."
    );
    Ok(())
}
