use super::*;
type TestResult = Result<(), Box<dyn std::error::Error>>;
const FIXTURE_JSON: &str = include_str!(concat!(
    env!("OUT_DIR"),
    "/provider-registry-test-fixture.json"
));

async fn catalog() -> Result<(ReplayDb, tempfile::TempDir, Router), Box<dyn std::error::Error>> {
    let db = start_db().await;
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("provider-registry.json");
    tokio::fs::write(&path, FIXTURE_JSON).await?;
    let router = mounted(&db.url(), ProviderRegistryConfig::new(Some(path)));
    Ok((db, directory, router))
}

#[tokio::test]
async fn unimplemented_provider_connections_never_disclose_registry_accounts() -> TestResult {
    let db = start_db().await;
    let mut registry: Value = serde_json::from_str(FIXTURE_JSON)?;
    registry["toolProviders"]["sample-tools"]["connections"]["sample"] =
        json!({"items":[{"connectionId":"private-account"}]});
    registry["toolProviders"]["sample-tools"]["authStatus"]["private-account"] = json!("completed");
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("registry.json");
    tokio::fs::write(&path, serde_json::to_vec(&registry)?).await?;
    let router = mounted(&db.url(), ProviderRegistryConfig::new(Some(path)));
    for path in [
        "/api/tool-providers/sample-tools/connections?toolkit=sample",
        "/api/tool-providers/sample-tools/health",
        "/api/tool-providers/sample-tools/toolkits",
        "/api/tool-providers/sample-tools/tools",
        "/api/tool-providers/sample-tools/tools/echo/schema",
        "/api/tool-providers/sample-tools/connection-fields?toolkit=sample",
        "/api/tool-providers/sample-tools/auth-status/private-account",
    ] {
        let (status, body) = get(&router, path).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");
        assert_eq!(body, json!({"error":"Provider adapter unavailable"}));
    }
    Ok(())
}

#[tokio::test]
async fn mounted_tool_provider_catalog_rejects_nonnumeric_page() -> TestResult {
    let (_db, _dir, router) = catalog().await?;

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
    let (_db, _dir, router) = catalog().await?;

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
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{missing_schema}");
    assert_eq!(missing_schema["error"], "Provider adapter unavailable");
    Ok(())
}
