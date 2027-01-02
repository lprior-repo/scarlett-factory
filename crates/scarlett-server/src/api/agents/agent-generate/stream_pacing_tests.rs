use super::*;

#[tokio::test]
async fn stream_pacing_segments_text_and_preserves_terminal_event() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    seed(&pool).await?;
    let provider = Loopback::start().await?;
    let router = provider.router(router);
    let path = "/api/agents/stored-native-agent/stream";
    let invalid = send_raw(&router, Method::POST, path, Some(json!({"messages":PROMPT,"smoothStream":{"chunkChars":0,"delayMs":20}}))).await?;
    assert_eq!(invalid.status(), StatusCode::BAD_REQUEST);
    assert!(provider.requests().is_empty());

    let response = send_raw(&router, Method::POST, path, Some(json!({"messages":PROMPT,"smoothStream":{"chunkChars":8,"delayMs":20}}))).await?;
    assert_eq!(response.status(), StatusCode::OK);
    let mut body = response.into_body().into_data_stream();
    use futures_util::StreamExt as _;
    let mut last_delta = None;
    let mut text = String::new();
    let mut finish = false;
    while let Some(bytes) = tokio::time::timeout(Duration::from_secs(5), body.next()).await? {
        let bytes = bytes?;
        for line in std::str::from_utf8(&bytes)?.lines().filter_map(|line| line.strip_prefix("data: ")) {
            if line == "[DONE]" { continue }
            let event: Value = serde_json::from_str(line)?;
            if event["type"] == "text-delta" {
                let now = tokio::time::Instant::now();
                if let Some(previous) = last_delta {
                    assert!(now.duration_since(previous) >= Duration::from_millis(20));
                }
                last_delta = Some(now);
                let delta = event["payload"]["text"].as_str().ok_or("missing delta")?;
                assert!((1..=8).contains(&delta.chars().count()));
                text.push_str(delta);
            } else if event["type"] == "finish" {
                assert_eq!(text, ANSWER);
                finish = true;
            }
        }
    }
    assert!(finish);
    assert_eq!(provider.requests().len(), 1);
    Ok(())
}
