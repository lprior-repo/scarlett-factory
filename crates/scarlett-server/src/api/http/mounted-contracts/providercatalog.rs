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
async fn mounted_tool_provider_catalog_filters_raw_fixture_and_validates_indices() -> TestResult {
    let db = start_db().await;
    let mut registry: Value = serde_json::from_str(FIXTURE_JSON)?;
    let tools = json!({
        "data": [
            {"slug":"one","name":"Alpha","description":"First note","toolkit":"kit","extra":{"retained":true}},
            {"slug":"two","name":"Beta","description":"Needle detail","toolkit":"other","extra":{"retained":true}},
            {"slug":"three","name":"Gamma","description":"NEEDLE final","toolkit":"kit","extra":{"retained":true}}
        ],
        "metadata": {"revision":"fixture-v2","opaque":[1,true,null]}
    });
    registry["toolProviders"]["sample-tools"]["tools"] = tools.clone();
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("provider-registry.json");
    tokio::fs::write(&path, serde_json::to_vec(&registry)?).await?;
    let router = mounted(&db.url(), ProviderRegistryConfig::new(Some(path)));

    let (status, unqueried) = get(&router, "/api/tool-providers/sample-tools/tools").await;
    assert_eq!(status, StatusCode::OK, "{unqueried}");
    assert_eq!(
        unqueried,
        json!({
            "data": [
                {"slug":"one","name":"Alpha","description":"First note","toolkit":"kit"},
                {"slug":"two","name":"Beta","description":"Needle detail","toolkit":"other"},
                {"slug":"three","name":"Gamma","description":"NEEDLE final","toolkit":"kit"}
            ]
        })
    );
    assert!(unqueried["data"][0].get("id").is_none());
    assert!(unqueried["data"][0].get("extra").is_none());

    let (status, filtered) = get(
        &router,
        "/api/tool-providers/sample-tools/tools?toolkit=kit&search=needle&page=1&perPage=1",
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{filtered}");
    assert_eq!(
        filtered["data"],
        json!([{"slug":"three","name":"Gamma","description":"NEEDLE final","toolkit":"kit"}])
    );
    assert_eq!(
        filtered["pagination"],
        json!({"total":1,"page":1,"perPage":1,"hasMore":false})
    );
    assert_eq!(filtered["data"][0]["slug"], "three");

    let (status, name_search) = get(
        &router,
        "/api/tool-providers/sample-tools/tools?search=ALPHA&toolkit=kit",
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{name_search}");
    assert_eq!(
        name_search["data"],
        json!([{"slug":"one","name":"Alpha","description":"First note","toolkit":"kit"}])
    );

    let (status, second_page) = get(
        &router,
        "/api/tool-providers/sample-tools/tools?toolkit=kit&page=0x2&perPage=1",
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{second_page}");
    assert_eq!(
        second_page["data"],
        json!([{"slug":"three","name":"Gamma","description":"NEEDLE final","toolkit":"kit"}])
    );
    assert_eq!(second_page["pagination"]["page"], 2);

    let (status, first_page) = get(
        &router,
        "/api/tool-providers/sample-tools/tools?toolkit=kit&page=1&perPage=1",
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{first_page}");
    assert_eq!(
        first_page["data"],
        json!([{"slug":"one","name":"Alpha","description":"First note","toolkit":"kit"}])
    );
    assert_eq!(first_page["pagination"]["hasMore"], true);

    let (status, beyond_final) = get(
        &router,
        "/api/tool-providers/sample-tools/tools?toolkit=kit&page=3&perPage=1",
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{beyond_final}");
    assert_eq!(beyond_final["data"], json!([]));
    assert_eq!(beyond_final["pagination"]["hasMore"], false);

    let (status, huge_page) = get(
        &router,
        "/api/tool-providers/sample-tools/tools?page=9007199254740992",
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{huge_page}");
    assert_eq!(huge_page["data"], json!([]));

    let (status, exact_large_page) = get(
        &router,
        "/api/tool-providers/sample-tools/tools?page=9007199254740993",
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{exact_large_page}");
    assert_eq!(exact_large_page["data"], json!([]));
    assert_eq!(
        exact_large_page["pagination"]["page"],
        json!(9007199254740993_u64)
    );

    let (status, exact_radix_per_page) = get(
        &router,
        "/api/tool-providers/sample-tools/tools?perPage=0x20000000000001",
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{exact_radix_per_page}");
    assert_eq!(
        exact_radix_per_page["data"],
        json!([
            {"slug":"one","name":"Alpha","description":"First note","toolkit":"kit"},
            {"slug":"two","name":"Beta","description":"Needle detail","toolkit":"other"},
            {"slug":"three","name":"Gamma","description":"NEEDLE final","toolkit":"kit"}
        ])
    );
    assert_eq!(
        exact_radix_per_page["pagination"]["perPage"],
        json!(9007199254740993_u64)
    );

    let (status, malformed_query) =
        get(&router, "/api/tool-providers/sample-tools/tools?page=%ZZ").await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{malformed_query}");

    let (status, unknown_invalid) =
        get(&router, "/api/tool-providers/unknown-provider/tools?page=0").await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{unknown_invalid}");

    let (status, both_invalid) = get(
        &router,
        "/api/tool-providers/sample-tools/tools?page=0&perPage=1.5",
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{both_invalid}");
    assert_eq!(both_invalid["issues"].as_array().map(Vec::len), Some(2));
    let issue_fields = both_invalid["issues"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|issue| issue["field"].as_str())
        .collect::<Vec<_>>();
    assert_eq!(issue_fields, ["page", "perPage"]);

    let (status, huge_per_page) = get(
        &router,
        "/api/tool-providers/sample-tools/tools?perPage=9007199254740992",
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{huge_per_page}");
    assert_eq!(huge_per_page["data"], exact_radix_per_page["data"]);

    let (status, radix_per_page) = get(
        &router,
        "/api/tool-providers/sample-tools/tools?toolkit=kit&page=1&perPage=0b10",
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{radix_per_page}");
    assert_eq!(
        radix_per_page["data"],
        json!([
            {"slug":"one","name":"Alpha","description":"First note","toolkit":"kit"},
            {"slug":"three","name":"Gamma","description":"NEEDLE final","toolkit":"kit"}
        ])
    );
    assert_eq!(radix_per_page["pagination"]["perPage"], 2);

    for query in ["page=0", "page=1.5", "perPage=0"] {
        let (status, body) = get(
            &router,
            &format!("/api/tool-providers/sample-tools/tools?{query}"),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{query}: {body}");
    }
    Ok(())
}

#[tokio::test]
async fn mounted_tool_provider_catalog_returns_registry_data() -> TestResult {
    let (_db, _dir, router) = catalog().await?;

    let (status, toolkits) = get(&router, "/api/tool-providers/sample%2Dtools/toolkits").await;
    assert_eq!(status, StatusCode::OK, "{toolkits}");
    assert_eq!(toolkits["data"], json!([{"slug":"sample","name":"Sample"}]));

    let (status, listed) = get(&router, "/api/tool-providers").await;
    assert_eq!(status, StatusCode::OK, "{listed}");
    assert_eq!(
        listed["providers"][0]["capabilities"],
        json!({
            "multipleConnectionsPerToolkit":false,
            "batchConnectionStatus":false,
            "reauthorizeReusesConnectionId":false
        })
    );

    let (status, tools) = get(
        &router,
        "/api/tool-providers/sample-tools/tools?page=1&perPage=10",
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{tools}");
    assert_eq!(tools["data"], json!([{"slug":"echo","name":"Echo"}]));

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
        "/api/tool-providers/sample-tools/auth-status/private-account",
    ] {
        let (status, body) = get(&router, path).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");
        assert_eq!(body, json!({"error":"Provider connection adapter unavailable"}));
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
    assert_eq!(status, StatusCode::NOT_FOUND, "{missing_schema}");
    assert_eq!(missing_schema["error"], "Provider resource not found");
    Ok(())
}

#[tokio::test]
async fn mounted_tool_provider_catalog_rejects_rows_without_names() -> TestResult {
    let db = start_db().await;
    let mut registry: Value = serde_json::from_str(FIXTURE_JSON)?;
    registry["toolProviders"]["sample-tools"]["toolkits"]["data"][0]
        .as_object_mut()
        .ok_or("toolkit must be an object")?
        .remove("name");
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("provider-registry.json");
    tokio::fs::write(&path, serde_json::to_vec(&registry)?).await?;
    let router = mounted(&db.url(), ProviderRegistryConfig::new(Some(path.clone())));

    let (status, body) = get(&router, "/api/tool-providers/sample-tools/toolkits").await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{body}");
    assert_eq!(body, json!({"error":"Invalid provider registry"}));

    registry["toolProviders"]["sample-tools"]["toolkits"]["data"][0] =
        json!({"slug":"sample","name":"Sample"});
    registry["toolProviders"]["sample-tools"]["tools"]["data"][0]
        .as_object_mut()
        .ok_or("tool must be an object")?
        .remove("name");
    tokio::fs::write(&path, serde_json::to_vec(&registry)?).await?;
    let (status, body) = get(
        &router,
        "/api/tool-providers/sample-tools/tools?page=1&perPage=10",
    )
    .await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{body}");
    assert_eq!(body, json!({"error":"Invalid provider registry"}));
    Ok(())
}

#[tokio::test]
async fn mounted_tool_provider_catalog_preserves_canonical_capabilities_and_normalizes_older_toolkit_id()
-> TestResult {
    let db = start_db().await;
    let mut registry: Value = serde_json::from_str(FIXTURE_JSON)?;
    registry["toolProviders"]["sample-tools"]["toolkits"]["data"][0] =
        json!({"id":"legacy-sample","name":"Legacy sample"});
    registry["toolProviders"]["sample-tools"]["tools"]["data"][0] =
        json!({"id":"legacy-echo","name":"Legacy echo"});
    registry["toolProviders"]["sample-tools"]["capabilities"] = json!({
        "multipleConnectionsPerToolkit": false,
        "batchConnectionStatus": false,
        "reauthorizeReusesConnectionId": false,
        "supportsRevoke": false
    });
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("provider-registry.json");
    tokio::fs::write(&path, serde_json::to_vec(&registry)?).await?;
    let router = mounted(&db.url(), ProviderRegistryConfig::new(Some(path)));

    let (status, listed) = get(&router, "/api/tool-providers").await;
    assert_eq!(status, StatusCode::OK, "{listed}");
    assert_eq!(
        listed["providers"][0]["capabilities"],
        json!({
            "multipleConnectionsPerToolkit": false,
            "batchConnectionStatus": false,
            "reauthorizeReusesConnectionId": false,
            "supportsRevoke": false
        })
    );

    let (status, toolkits) = get(&router, "/api/tool-providers/sample-tools/toolkits").await;
    assert_eq!(status, StatusCode::OK, "{toolkits}");
    assert_eq!(
        toolkits["data"],
        json!([{"slug":"legacy-sample","name":"Legacy sample"}])
    );

    let (status, tools) = get(
        &router,
        "/api/tool-providers/sample-tools/tools?page=1&perPage=10",
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{tools}");
    assert_eq!(
        tools["data"],
        json!([{"slug":"legacy-echo","name":"Legacy echo"}])
    );
    Ok(())
}
