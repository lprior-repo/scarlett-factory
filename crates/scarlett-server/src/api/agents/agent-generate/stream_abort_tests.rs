use super::*;
use futures_util::{StreamExt, stream};
use std::convert::Infallible;

#[tokio::test]
async fn generated_run_id_aborts_live_stream_and_releases_it() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    seed(&pool).await?;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}/v1", listener.local_addr()?);
    let app = Router::new().route("/v1/responses", post(|| async {
        let initial = stream::once(async {
            Ok::<_, Infallible>(axum::body::Bytes::from_static(
                b"data: {\"type\":\"response.output_text.delta\",\"item_id\":\"msg\",\"output_index\":0,\"content_index\":0,\"delta\":\"partial\"}\n\n",
            ))
        });
        let body = axum::body::Body::from_stream(initial.chain(stream::pending()));
        ([(header::CONTENT_TYPE, "text/event-stream")], body)
    }));
    let server = tokio::spawn(async move { let _ = axum::serve(listener, app).await; });
    let router = router.layer(Extension(ProviderEndpointOverride { base, key: KEY.to_owned() }));
    let response = send_raw(&router, Method::POST, "/api/agents/stored-native-agent/stream", Some(json!({"messages":PROMPT}))).await?;
    assert_eq!(response.status(), StatusCode::OK);
    let mut body = response.into_body().into_data_stream();
    let mut run_id = None;
    while run_id.is_none() {
        let bytes = tokio::time::timeout(Duration::from_secs(5), body.next()).await?.ok_or("stream closed")??;
        for line in std::str::from_utf8(&bytes)?.lines().filter_map(|line| line.strip_prefix("data: ")) {
            if let Ok(event) = serde_json::from_str::<Value>(line) {
                if event["type"] == "text-delta" {
                    assert_eq!(event["payload"]["text"], "partial");
                    run_id = event["runId"].as_str().map(str::to_owned);
                }
            }
        }
    }
    let run_id = run_id.ok_or("missing run id")?;
    uuid::Uuid::parse_str(&run_id)?;
    let abort_router = router.clone();
    let path = format!("/api/agents/stored-native-agent/runs/{run_id}/abort");
    let abort = tokio::spawn(async move { send(&abort_router, Method::POST, &path, None).await.map_err(|error| error.to_string()) });
    let mut aborted = false;
    while let Some(bytes) = tokio::time::timeout(Duration::from_secs(5), body.next()).await? {
        for line in std::str::from_utf8(&bytes?)?.lines().filter_map(|line| line.strip_prefix("data: ")) {
            if let Ok(event) = serde_json::from_str::<Value>(line) {
                if event["type"] == "abort" { assert_eq!(event["runId"], run_id); aborted = true; }
                assert_ne!(event["type"], "finish");
            }
        }
    }
    let (status, result) = tokio::time::timeout(Duration::from_secs(5), abort).await??.map_err(std::io::Error::other)?;
    assert_eq!(status, StatusCode::OK, "{result}");
    assert_eq!(result["aborted"], true);
    assert!(aborted);
    let (status, result) = send(&router, Method::POST, &format!("/api/agents/stored-native-agent/runs/{run_id}/abort"), None).await?;
    assert_eq!(status, StatusCode::OK, "{result}");
    assert_eq!(result["aborted"], false);
    server.abort();
    Ok(())
}
