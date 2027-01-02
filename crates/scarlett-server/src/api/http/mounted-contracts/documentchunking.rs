use super::*;

#[tokio::test]
async fn chunks_plain_text_and_json_without_splitting_unicode() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let (status, metadata) = send(&router, Method::GET, "/api/tools/chunk-document", None).await?;
    assert_eq!(status, StatusCode::OK);
    let schema: Value =
        serde_json::from_str(metadata["inputSchema"].as_str().ok_or("missing schema")?)?;
    assert_eq!(
        schema["json"]["properties"]["mediaType"]["enum"],
        json!(["text/plain", "application/json"])
    );
    let (status, tools) = send(&router, Method::GET, "/api/tools", None).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(tools["chunk-document"]["id"], "chunk-document");

    for (media_type, content, size, expected) in [
        (
            "text/plain",
            "ab 🌱cd ef",
            2,
            json!(["ab", "🌱", "cd", "ef"]),
        ),
        (
            "application/json",
            r#"{"place":["north\u0020bank",42]}"#,
            10,
            json!(["place", "north bank", "42"]),
        ),
    ] {
        let (status, result) = execute(&router, media_type, content, size).await?;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(result, json!({"chunks":expected}));
    }
    Ok(())
}

#[tokio::test]
async fn document_chunker_rejects_invalid_documents_and_enforces_limits() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let full = "a".repeat(8192);
    let (status, result) = execute(&router, "text/plain", &full, 2).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(result["chunks"], json!(vec!["aa"; 4096]));
    let (status, result) = execute(&router, "text/plain", &(full + "a"), 2).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        result["error"],
        "Document produces too many chunks; increase maxChunkChars"
    );
    for (media_type, content, size) in [
        ("application/json", "{", 10),
        ("text/html", "<p>sample</p>", 10),
        ("text/plain", "sample", 0),
        ("text/plain", "🌱", 1),
        ("text/plain", "sample", 16_385),
        ("text/plain", &"a".repeat(262_145), 1024),
    ] {
        let (status, result) = execute(&router, media_type, content, size).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(result.get("chunks").is_none());
    }
    Ok(())
}

#[tokio::test]
async fn script_tool_runs_document_calls_and_stops_infinite_scripts() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let (status, metadata) = send(&router, Method::GET, "/api/tools/run-script", None).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(metadata["id"], "run-script");
    let script = r#"JSON.parse(chunkDocument(JSON.stringify({content:"north bank",mediaType:"text/plain",maxChunkChars:5}))).chunks"#;
    let (status, result) = send(&router, Method::POST, "/api/tools/run-script/execute", Some(json!({"data":{"script":script}}))).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(result, json!({"result":["north","bank"]}));
    let (status, _) = send(&router, Method::POST, "/api/tools/run-script/execute", Some(json!({"data":{"script":"while (true) {}"}}))).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    Ok(())
}

async fn execute(
    router: &Router,
    media_type: &str,
    content: &str,
    size: usize,
) -> TestResult<(StatusCode, Value)> {
    send(
        router,
        Method::POST,
        "/api/tools/chunk-document/execute",
        Some(json!({
            "data":{"mediaType":media_type,"content":content,"maxChunkChars":size}
        })),
    )
    .await
}
