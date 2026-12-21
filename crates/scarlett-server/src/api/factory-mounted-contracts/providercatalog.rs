use super::*;
type TestResult = Result<(), Box<dyn std::error::Error>>;
async fn catalog() -> Result<(ReplayDb, Router), Box<dyn std::error::Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let path = std::path::PathBuf::from(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../rust/tools/fixtures/provider-registry.json"
    ));
    let router = mounted(&db.url(), ProviderRegistryConfig::new(Some(path)));
    Ok((db, router))
}

#[tokio::test]
async fn mounted_tool_provider_catalog_returns_registry_data() -> TestResult {
    let (_db, router) = catalog().await?;

    let (status, toolkits) = get(&router, "/api/tool-providers/sample-tools/toolkits").await;
    assert_eq!(status, StatusCode::OK, "{toolkits}");
    assert_eq!(toolkits["data"], json!([{"id":"sample"}]));

    let (status, tools) = get(
        &router,
        "/api/tool-providers/sample-tools/tools?page=1&perPage=10",
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{tools}");
    assert_eq!(tools["data"], json!([{"id":"echo","name":"Echo"}]));

    let (status, schema) = get(
        &router,
        "/api/tool-providers/sample-tools/tools/echo/schema",
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{schema}");
    assert_eq!(schema["inputSchema"], json!({"type":"object"}));

    let (status, health) = get(&router, "/api/tool-providers/sample-tools/health").await;
    assert_eq!(status, StatusCode::OK, "{health}");
    assert_eq!(health["ok"], true);

    let (status, fields) = get(
        &router,
        "/api/tool-providers/sample-tools/connection-fields?toolkit=sample",
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{fields}");
    assert_eq!(fields, json!({"fields":[]}));
    Ok(())
}

#[tokio::test]
async fn mounted_tool_provider_catalog_rejects_nonnumeric_page() -> TestResult {
    let (_db, router) = catalog().await?;

    let (status, body) = get(
        &router,
        "/api/tool-providers/sample-tools/tools?page=not-a-number&perPage=10",
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(
        body,
        json!({
            "error": "Invalid query parameters",
            "issues": [{
                "field": "page",
                "message": "Invalid input: expected number, received NaN"
            }]
        })
    );
    Ok(())
}

#[tokio::test]
async fn mounted_tool_provider_catalog_rejects_missing_toolkit_and_schema() -> TestResult {
    let (_db, router) = catalog().await?;

    let (status, missing_toolkit) = get(
        &router,
        "/api/tool-providers/sample-tools/connection-fields",
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{missing_toolkit}");
    assert_eq!(missing_toolkit["issues"][0]["field"], "toolkit");

    let (status, missing_schema) = get(
        &router,
        "/api/tool-providers/sample-tools/tools/missing/schema",
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{missing_schema}");
    assert_eq!(missing_schema["error"], "Provider resource not found");
    Ok(())
}
