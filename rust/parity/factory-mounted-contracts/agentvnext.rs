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

use crate::units::factory_mastra_api_agent_generate::ProviderEndpointOverride;

const MODEL: &str = "openai/gpt-4o-mini";
const ANSWER: &str = "vnext route answer";

#[derive(Clone)]
struct ProviderState {
    requests: Arc<Mutex<Vec<Value>>>,
}

async fn provider_response(
    State(state): State<ProviderState>,
    Json(request): Json<Value>,
) -> Response {
    state
        .requests
        .lock()
        .expect("provider request lock")
        .push(request.clone());
    if request["stream"] == true {
        return Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, "text/event-stream")
            .body(Body::from(concat!(
                "data: {\"type\":\"response.output_text.delta\",\"item_id\":\"message-vnext\",\"delta\":\"vnext route answer\"}\n\n",
                "data: {\"type\":\"response.completed\",\"response\":{\"id\":\"response-vnext\",\"status\":\"completed\",\"output\":[{\"id\":\"message-vnext\",\"type\":\"message\",\"role\":\"assistant\",\"content\":[{\"type\":\"output_text\",\"text\":\"vnext route answer\"}]}],\"usage\":{\"input_tokens\":3,\"output_tokens\":4,\"total_tokens\":7}}}\n\n",
                "data: [DONE]\n\n"
            )))
            .expect("stream provider response");
    }
    Json(json!({
        "id":"response-vnext",
        "status":"completed",
        "output":[{"id":"message-vnext","type":"message","role":"assistant",
            "content":[{"type":"output_text","text":ANSWER}]}],
        "usage":{"input_tokens":3,"output_tokens":4,"total_tokens":7}
    }))
    .into_response()
}

async fn provider() -> TestResult<(String, Arc<Mutex<Vec<Value>>>, tokio::task::JoinHandle<()>)> {
    let requests = Arc::new(Mutex::new(Vec::new()));
    let app = Router::new()
        .route("/v1/responses", post(provider_response))
        .with_state(ProviderState {
            requests: Arc::clone(&requests),
        });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}/v1", listener.local_addr()?);
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok((base, requests, server))
}

fn with_provider(router: Router, base: String) -> Router {
    router.layer(axum::Extension(ProviderEndpointOverride {
        base,
        key: "mounted-vnext-test-key".to_owned(),
    }))
}

fn generation_body() -> Value {
    json!({
        "messages":[{"role":"user","content":"Answer the vnext route probe."}],
        "model":MODEL,
        "instructions":"Follow the request exactly.",
        "activeTools":[],
        "runId":"mounted-vnext-generate"
    })
}

#[tokio::test]
async fn generate_vnext_reaches_native_generation_and_provider() -> TestResult {
    let fx = fixture().await?;
    let (base, requests, server) = provider().await?;
    let router = with_provider(router_for(&fx).await?, base);
    let (status, result) = send(
        &router,
        Method::POST,
        "/api/agents/workflow-builder/generate/vnext",
        Some(generation_body()),
    )
    .await?;
    server.abort();

    assert_eq!(status, StatusCode::OK, "{result}");
    assert_eq!(result["text"], ANSWER, "{result}");
    assert_eq!(result["runId"], "mounted-vnext-generate");
    let captured = requests.lock().expect("provider request lock");
    assert_eq!(captured.len(), 1);
    assert_eq!(captured[0]["model"], "gpt-4o-mini");
    assert_ne!(captured[0]["stream"], true);
    let input = captured[0]["input"].to_string();
    assert!(input.contains("Answer the vnext route probe."), "{input}");
    assert!(input.contains("Follow the request exactly."), "{input}");
    Ok(())
}

#[tokio::test]
async fn stream_vnext_reaches_native_stream_and_uses_record_separator_framing() -> TestResult {
    let fx = fixture().await?;
    let (base, requests, server) = provider().await?;
    let router = with_provider(router_for(&fx).await?, base);
    let (status, headers, bytes) = raw(
        &router,
        Method::POST,
        "/api/agents/workflow-builder/stream/vnext",
        Some(generation_body()),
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
        Some("text/plain")
    );
    let stream = String::from_utf8(bytes.to_vec())?;
    assert!(stream.contains('\u{1e}'), "{stream}");
    assert!(!stream.contains("data: "), "{stream}");
    let events = stream
        .split('\u{1e}')
        .filter(|event| !event.trim().is_empty())
        .map(serde_json::from_str::<Value>)
        .collect::<Result<Vec<_>, _>>()?;
    assert!(
        events
            .iter()
            .any(|event| { event["type"] == "text-delta" && event["payload"]["text"] == ANSWER }),
        "{events:?}"
    );
    assert!(
        events.iter().any(|event| {
            event["type"] == "finish" && event["payload"]["stopCause"] == "model_finished"
        }),
        "{events:?}"
    );
    assert_eq!(requests.lock().expect("provider request lock").len(), 1);
    assert_eq!(
        requests.lock().expect("provider request lock")[0]["stream"],
        true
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

#[tokio::test]
async fn deprecated_stream_vnext_returns_gone_for_valid_message_payload() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let (status, body) = send(
        &router,
        Method::POST,
        "/api/agents/workflow-builder/streamVNext",
        Some(json!({
            "messages":[{"role":"user","content":"Do not start generation."}],
            "model":MODEL,
            "instructions":"Be helpful."
        })),
    )
    .await?;

    assert_eq!(status, StatusCode::GONE);
    assert_eq!(
        body,
        json!({"error":"This endpoint is deprecated. Please use /stream instead."})
    );
    Ok(())
}
