use super::*;
use axum::{Json, extract::State, http::HeaderMap, routing::post, Router};
use tokio::sync::mpsc;

#[tokio::test]
async fn configured_gateway_forwards_model_and_judge_settings() -> Result<(), Box<dyn std::error::Error>> {
    async fn upstream(
        State(sender): State<mpsc::Sender<(HeaderMap, Value)>>,
        headers: HeaderMap,
        Json(body): Json<Value>,
    ) -> Json<Value> {
        let _ = sender.send((headers, body)).await;
        Json(json!({"choices":[{"finish_reason":"stop","message":{"content":"{\"score\":0.75,\"reason\":\"accepted\"}"}}]}))
    }
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    let (sender, mut receiver) = mpsc::channel(1);
    let app = Router::new().route("/custom/v1/chat/completions", post(upstream)).with_state(sender);
    let server = tokio::spawn(async move { axum::serve(listener, app).await });
    let config = StoredJudgeConfig::gateway(&format!("http://{address}/custom"), "fixture-key")?;
    let gateway = config.0.as_deref().ok_or("gateway disabled")?;
    let (result, _) = evaluate(gateway, "chosen-model", "judge", "Check accuracy.", "sample output", "org", "project", (0.2, 0.9)).await?;
    let (headers, request) = tokio::time::timeout(Duration::from_secs(2), receiver.recv()).await?.ok_or("no upstream request")?;
    assert_eq!(headers["authorization"], "Bearer fixture-key");
    assert_eq!(request["model"], "chosen-model");
    assert_eq!(request["max_completion_tokens"], 768);
    assert_eq!(request["messages"][0]["content"], "Check accuracy.\n\nReturn a score between 0.2 and 0.9, inclusive.");
    assert_eq!(request["messages"][1]["content"], "sample output");
    assert_eq!(request["response_format"]["type"], "json_schema");
    assert_eq!(result.score, 0.75);
    assert_eq!(result.reason, "accepted");
    server.abort();
    Ok(())
}
