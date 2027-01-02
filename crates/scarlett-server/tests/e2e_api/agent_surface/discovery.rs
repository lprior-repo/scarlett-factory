use serde_json::json;

use crate::e2e_support::{Caller, Stack};

use super::expect;

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn public_entry_points_serve_html_and_health() -> anyhow::Result<()> {
    let stack = Stack::start().await?;
    let local = Caller::local();

    let root = stack.get(&local, "/").await?;
    expect(&root, 200, "JSON discovery root")?;
    anyhow::ensure!(
        root.json
            == json!({"urls":{
                "openapi_url":"/api/v1/openapi.json",
                "current_user_url":"/api/v1/user",
                "health_url":"/health"
            }}),
        "unexpected discovery root: {}",
        root.text
    );

    let api_root = stack.get(&local, "/api").await?;
    expect(&api_root, 200, "api reference page")?;
    anyhow::ensure!(
        api_root.text.contains("/swagger-ui"),
        "api page does not link the reference: {}",
        api_root.text
    );

    let health = stack.get(&local, "/health").await?;
    expect(&health, 200, "health")?;
    anyhow::ensure!(
        health.json["success"] == true && health.json["status"] == "ok",
        "health body: {}",
        health.text
    );

    let reference = stack.get(&local, "/swagger-ui").await?;
    expect(&reference, 200, "swagger ui")?;
    anyhow::ensure!(
        reference.text.contains("<h2>Agents</h2>")
            && reference.text.contains("href=\"/api/openapi.json\"")
            && !reference.text.to_ascii_lowercase().contains("<script"),
        "reference page is not the script-free API reference: {}",
        &reference.text[..reference.text.len().min(400)]
    );

    let openapi = stack.get(&local, "/api/openapi.json").await?;
    expect(&openapi, 200, "openapi document")?;
    anyhow::ensure!(
        openapi.json["openapi"] == "3.1.0"
            && openapi.json["info"]["title"] == "Scarlett Factory API"
            && openapi.json["servers"][0]["url"] == "/api"
            && openapi.json["paths"]["/agents"]["get"]["summary"] == "List all agents",
        "unexpected openapi document: {}",
        &openapi.text[..openapi.text.len().min(400)]
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn system_surfaces_report_runtime_metadata_and_unconfigured_providers() -> anyhow::Result<()> {
    let stack = Stack::start().await?;
    let local = Caller::local();

    let packages = stack.get(&local, "/api/system/packages").await?;
    expect(&packages, 200, "system packages")?;
    anyhow::ensure!(
        packages.json["runtime"]["language"] == "Rust"
            && packages.json["storageType"] == "PostgreSQL"
            && packages.json["observabilityEnabled"] == true
            && packages.json["observabilityStorageType"] == "pg",
        "unexpected packages body: {}",
        packages.text
    );
    anyhow::ensure!(
        packages.json["packages"]
            .as_array()
            .is_some_and(|entries| entries.iter().any(|entry| entry["name"] == "scarlett-server")),
        "scarlett-server package missing: {}",
        packages.text
    );

    let schema = stack.get(&local, "/api/system/api-schema").await?;
    expect(&schema, 200, "system api schema")?;
    anyhow::ensure!(
        schema.json["version"] == 1
            && schema.json["routes"]
                .as_array()
                .is_some_and(|routes| routes.len() > 100),
        "unexpected api schema document: {}",
        &schema.text[..schema.text.len().min(400)]
    );

    let anonymous_schema = stack
        .get(&Caller::Anonymous, "/api/system/api-schema")
        .await?;
    expect(&anonymous_schema, 401, "anonymous api schema")?;

    let fleet = stack.get(&local, "/api/factory/fleet/status").await?;
    expect(&fleet, 200, "fleet status")?;
    anyhow::ensure!(
        fleet.json["configured"] == false,
        "unexpected fleet status: {}",
        fleet.text
    );

    let providers = stack.get(&local, "/api/processor-providers").await?;
    expect(&providers, 503, "unconfigured processor providers")?;
    anyhow::ensure!(
        providers.json["error"] == "Editor is not configured",
        "unexpected provider list error: {}",
        providers.text
    );

    let provider = stack
        .get(&local, "/api/processor-providers/never-configured")
        .await?;
    expect(&provider, 503, "unconfigured processor provider")?;
    anyhow::ensure!(
        provider.json["error"] == "Editor is not configured",
        "unexpected provider detail error: {}",
        provider.text
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn oauth_protected_resource_discovery_is_absent_without_a_token() -> anyhow::Result<()> {
    let stack = Stack::start().await?;
    let local = Caller::local();

    let root = stack
        .get(&local, "/.well-known/oauth-protected-resource")
        .await?;
    expect(&root, 404, "oauth protected resource without token")?;
    anyhow::ensure!(
        root.json == json!({"error":"Not Found"}),
        "unexpected discovery body: {}",
        root.text
    );

    let mcp = stack
        .get(&local, "/.well-known/oauth-protected-resource/api/mcp")
        .await?;
    expect(&mcp, 404, "mcp oauth protected resource without token")?;
    anyhow::ensure!(
        mcp.json == json!({"error":"Not Found"}),
        "unexpected mcp discovery body: {}",
        mcp.text
    );
    Ok(())
}
