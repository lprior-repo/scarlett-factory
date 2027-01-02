use super::*;
use axum::{
    Json,
    extract::State,
    response::{IntoResponse, Response},
    routing::post,
};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};

const WORKFLOW_MODEL: &str = "openai/gpt-4o-mini";
const CODE_MODEL: &str = "openai/gpt-4.1-mini";

#[derive(Clone)]
struct EnhanceProvider {
    requests: Arc<Mutex<Vec<Value>>>,
}

fn content_text(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Array(parts) => parts.iter().map(content_text).collect::<Vec<_>>().join(""),
        Value::Object(object) => object.get("text").map(content_text).unwrap_or_default(),
        _ => String::new(),
    }
}

async fn enhance_response(
    State(state): State<EnhanceProvider>,
    headers: axum::http::HeaderMap,
    Json(request): Json<Value>,
) -> Response {
    assert_eq!(
        headers[axum::http::header::AUTHORIZATION],
        "Bearer enhanceprompt-loopback-key"
    );
    let user = request["input"]
        .as_array()
        .and_then(|items| items.iter().find(|item| item["role"] == "user"))
        .map(|item| content_text(&item["content"]))
        .unwrap_or_default();
    let current = user
        .lines()
        .find_map(|line| line.strip_prefix("Current: "))
        .unwrap_or_default();
    let feedback = user
        .lines()
        .find_map(|line| line.strip_prefix("User feedback: "))
        .unwrap_or_default();
    let output = json!({
        "explanation": format!("Applied only this request's feedback: {feedback}"),
        "new_prompt": format!("Enhanced for this request: {current}"),
    });
    if let Ok(mut requests) = state.requests.lock() {
        requests.push(request);
    }
    Json(json!({
        "id":"enhanceprompt-response",
        "status":"completed",
        "output":[{"id":"enhanceprompt-message","type":"message","role":"assistant",
            "content":[{"type":"output_text","text":output.to_string()}]}],
        "usage":{"input_tokens":8,"output_tokens":12,"total_tokens":20}
    }))
    .into_response()
}

async fn select_model(router: &Router, agent: &str, model: &str) -> TestResult {
    let (provider, model_id) = model.split_once('/').ok_or("model must include provider")?;
    let (status, body) = send(
        router,
        Method::POST,
        &format!("/api/agents/{agent}/model"),
        Some(json!({"provider":provider,"modelId":model_id})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    Ok(())
}

#[tokio::test]
async fn instructions_enhance_generates_structured_content_without_crossing_agent_scope()
-> TestResult {
    if std::env::var_os("SCARLETT_LOOPBACK_CONTRACT").is_none() {
        let requests = Arc::new(Mutex::new(Vec::new()));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let base = format!("http://{}/v1", listener.local_addr()?);
        let provider = Router::new()
            .route("/v1/responses", post(enhance_response))
            .with_state(EnhanceProvider {
                requests: Arc::clone(&requests),
            });
        let server = tokio::spawn(async move { axum::serve(listener, provider).await });

        run_with_provider(&base, "enhanceprompt-loopback-key").await?;
        server.abort();

        let captured = requests
            .lock()
            .map_err(|_| "provider request lock poisoned")?;
        assert_eq!(captured.len(), 3);
        assert_eq!(captured[2]["model"], "gpt-4o-mini");
        for (request, model, instructions, comment, other_instructions, other_comment) in [
            (
                &captured[0],
                WORKFLOW_MODEL.strip_prefix("openai/").unwrap_or_default(),
                "Only author persisted workflows.",
                "Keep the static-graph constraint explicit.",
                "Only modify the requested repository files.",
                "Preserve the user's chosen implementation scope.",
            ),
            (
                &captured[1],
                CODE_MODEL.strip_prefix("openai/").unwrap_or_default(),
                "Only modify the requested repository files.",
                "Preserve the user's chosen implementation scope.",
                "Only author persisted workflows.",
                "Keep the static-graph constraint explicit.",
            ),
        ] {
            assert_eq!(request["model"], model);
            assert_eq!(request["text"]["format"]["type"], "json_schema");
            assert_eq!(request["text"]["format"]["strict"], true);
            assert_eq!(request["text"]["format"]["name"], "enhance_instructions");
            assert_eq!(
                request["text"]["format"]["schema"]["required"],
                json!(["explanation", "new_prompt"])
            );
            let input = request["input"].to_string();
            assert!(input.contains("system prompt engineer"), "{input}");
            assert!(
                input.contains(&format!("Current: {instructions}")),
                "{input}"
            );
            assert!(
                input.contains(&format!("User feedback: {comment}")),
                "{input}"
            );
            assert!(!input.contains(other_instructions), "{input}");
            assert!(!input.contains(other_comment), "{input}");
        }

        return Ok(());
    }
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    select_model(&router, "workflow-builder", WORKFLOW_MODEL).await?;
    select_model(&router, "code-agent", CODE_MODEL).await?;

    for (agent, instructions, comment) in [
        (
            "workflow-builder",
            "Only author persisted workflows.",
            "Keep the static-graph constraint explicit.",
        ),
        (
            "code-agent",
            "Only modify the requested repository files.",
            "Preserve the user's chosen implementation scope.",
        ),
    ] {
        let (status, body) = send(
            &router,
            Method::POST,
            &format!("/api/agents/{agent}/instructions/enhance"),
            Some(json!({"instructions":instructions,"comment":comment})),
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(
            body,
            json!({
                "explanation":format!("Applied only this request's feedback: {comment}"),
                "new_prompt":format!("Enhanced for this request: {instructions}"),
            })
        );
    }

    let (status, body) = send(
        &router,
        Method::POST,
        "/api/stored/agents",
        Some(json!({
            "id":"enhance-fallback","name":"Fallback","instructions":"Help",
            "model":{"provider":"anthropic","name":"claude-3-5-haiku"},
            "modelList":[
                {"id":"off","provider":"openai","modelId":"gpt-4.1","enabled":false,"maxRetries":0},
                {"id":"unconnected","provider":"anthropic","modelId":"claude-3-5-haiku","enabled":true,"maxRetries":0},
                {"id":"connected","provider":"openai","modelId":"gpt-4o-mini","enabled":true,"maxRetries":0}
            ]
        })),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = send(
        &router,
        Method::POST,
        "/api/agents/enhance-fallback/instructions/enhance",
        Some(json!({"instructions":"Help","comment":"Shorter"})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["new_prompt"], "Enhanced for this request: Help");
    Ok(())
}
