use serde_json::json;

use crate::e2e_support::{Caller, Stack};

fn registry() -> serde_json::Value {
    json!({
        "processorProviders": {
            "sample-processor": {
                "info": {"id":"sample-processor","name":"Sample processor","description":"Fixture provider"},
                "availablePhases": ["inputStep"],
                "configSchema": {"type":"object","properties":{}}
            }
        },
        "toolProviders": {
            "sample-tools": {
                "info": {"id":"sample-tools","name":"Sample tools","description":"Fixture provider"},
                "displayName": "Sample tools",
                "toolkits": {"data":[{"slug":"sample","name":"Sample"}]},
                "tools": {"data":[{"slug":"echo","name":"Echo"}]},
                "schemas": {"echo":{"inputSchema":{"type":"object"}}},
                "health": {"ok":true},
                "authStatus": {"sample-auth":"complete"},
                "connections": {"sample":{"items":[],"pagination":{"page":1,"hasMore":false}}},
                "connection-fields": {"fields":[]},
                "usage": {"sample-connection":{"agents":[]}}
            }
        }
    })
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn configured_tool_provider_serves_catalog_connections_and_usage()
-> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let registry_path = directory.path().join("provider-registry.json");
    std::fs::write(&registry_path, serde_json::to_vec(&registry())?)?;
    let stack = Stack::start_with(vec![(
        "SCARLETT_PROVIDER_REGISTRY".into(),
        registry_path.display().to_string(),
    )])
    .await?;
    let who = Caller::local();
    let listed = stack.get(&who, "/api/tool-providers").await?;
    anyhow::ensure!(listed.status == 200, "list: {} {}", listed.status, listed.text);
    anyhow::ensure!(
        listed.json["providers"].as_array().is_some_and(|providers| providers.iter().any(|provider| provider["id"] == "sample-tools" && provider["name"] == "Sample tools")),
        "providers: {}",
        listed.text
    );
    let health = stack.get(&who, "/api/tool-providers/sample-tools/health").await?;
    anyhow::ensure!(health.status == 200 && health.json["ok"] == true, "health: {} {}", health.status, health.text);
    let auth = stack.get(&who, "/api/tool-providers/sample-tools/auth-status/sample-auth").await?;
    anyhow::ensure!(auth.status == 200 && auth.json["status"] == "complete", "auth status: {} {}", auth.status, auth.text);
    let missing_auth = stack.get(&who, "/api/tool-providers/sample-tools/auth-status/missing-auth").await?;
    anyhow::ensure!(missing_auth.status == 404, "missing auth: {} {}", missing_auth.status, missing_auth.text);
    let toolkits = stack.get(&who, "/api/tool-providers/sample-tools/toolkits").await?;
    anyhow::ensure!(
        toolkits.status == 200 && toolkits.json["data"] == json!([{"slug":"sample","name":"Sample"}]),
        "toolkits: {} {}",
        toolkits.status,
        toolkits.text
    );
    let tools = stack.get(&who, "/api/tool-providers/sample-tools/tools").await?;
    anyhow::ensure!(
        tools.status == 200 && tools.json["data"] == json!([{"slug":"echo","name":"Echo"}]),
        "tools: {} {}",
        tools.status,
        tools.text
    );
    let schema = stack.get(&who, "/api/tool-providers/sample-tools/tools/echo/schema").await?;
    anyhow::ensure!(schema.status == 200 && schema.json["inputSchema"] == json!({"type":"object"}), "schema: {} {}", schema.status, schema.text);
    let missing_schema = stack.get(&who, "/api/tool-providers/sample-tools/tools/missing/schema").await?;
    anyhow::ensure!(
        missing_schema.status == 404 && missing_schema.json["error"] == "Provider resource not found",
        "missing schema: {} {}",
        missing_schema.status,
        missing_schema.text
    );
    let bad_page = stack.get(&who, "/api/tool-providers/sample-tools/tools?page=not-a-number").await?;
    anyhow::ensure!(
        bad_page.status == 400 && bad_page.json["issues"][0]["field"] == "page",
        "bad page: {} {}",
        bad_page.status,
        bad_page.text
    );
    let connections = stack.get(&who, "/api/tool-providers/sample-tools/connections?toolkit=sample").await?;
    anyhow::ensure!(
        connections.status == 200 && connections.json["items"] == json!([]),
        "connections: {} {}",
        connections.status,
        connections.text
    );
    let fields = stack.get(&who, "/api/tool-providers/sample-tools/connection-fields?toolkit=sample").await?;
    anyhow::ensure!(fields.status == 200 && fields.json == json!({"fields":[]}), "fields: {} {}", fields.status, fields.text);
    let missing_toolkit = stack.get(&who, "/api/tool-providers/sample-tools/connection-fields").await?;
    anyhow::ensure!(
        missing_toolkit.status == 400 && missing_toolkit.json["issues"][0]["field"] == "toolkit",
        "missing toolkit: {} {}",
        missing_toolkit.status,
        missing_toolkit.text
    );
    let missing_provider = stack.get(&who, "/api/tool-providers/no-such-provider/health").await?;
    anyhow::ensure!(
        missing_provider.status == 404 && missing_provider.json["error"] == "Provider not found",
        "missing provider: {} {}",
        missing_provider.status,
        missing_provider.text
    );
    let public = stack.get(&Caller::Anonymous, "/api/tool-providers/sample-tools/health").await?;
    anyhow::ensure!(public.status == 401 && public.json["error"] == "unauthorized", "anonymous health: {} {}", public.status, public.text);
    let denied_usage = stack
        .get(&Caller::Anonymous, "/api/tool-providers/sample-tools/connections/surface-connection/usage")
        .await?;
    anyhow::ensure!(
        denied_usage.status == 401 && denied_usage.json["error"] == "unauthorized",
        "anonymous usage: {} {}",
        denied_usage.status,
        denied_usage.text
    );
    let missing_usage = stack
        .get(&who, "/api/tool-providers/sample-tools/connections/missing-connection/usage")
        .await?;
    anyhow::ensure!(
        missing_usage.status == 403
            && missing_usage.json["error"] == "You do not have permission to view usage for this connection",
        "missing usage: {} {}",
        missing_usage.status,
        missing_usage.text
    );
    sqlx::query(
        "INSERT INTO scarlett_tool_provider_connections \
         (\"authorId\", \"providerId\", \"connectionId\", toolkit, scope, \"createdAt\", \"updatedAt\") \
         VALUES ('local', 'sample-tools', 'surface-connection', 'sample', 'per-author', now(), now())",
    )
    .execute(stack.pool())
    .await?;
    let usage = stack
        .get(&who, "/api/tool-providers/sample-tools/connections/surface-connection/usage")
        .await?;
    anyhow::ensure!(usage.status == 200 && usage.json["agents"] == json!([]), "usage: {} {}", usage.status, usage.text);
    let removed = stack
        .call(&who, "DELETE", "/api/tool-providers/sample-tools/connections/surface-connection?toolkit=sample", None)
        .await?;
    anyhow::ensure!(
        removed.status == 200 && removed.json == json!({"ok":true,"revoked":false}),
        "disconnect: {} {}",
        removed.status,
        removed.text
    );
    let remaining: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM scarlett_tool_provider_connections WHERE \"providerId\" = 'sample-tools' AND \"connectionId\" = 'surface-connection'",
    )
    .fetch_one(stack.pool())
    .await?;
    anyhow::ensure!(remaining == 0, "disconnect left {remaining} rows");
    let removed_again = stack
        .call(&who, "DELETE", "/api/tool-providers/sample-tools/connections/surface-connection?toolkit=sample", None)
        .await?;
    anyhow::ensure!(
        removed_again.status == 403
            && removed_again.json["error"] == "You do not have permission to disconnect this connection",
        "missing disconnect: {} {}",
        removed_again.status,
        removed_again.text
    );
    std::fs::write(&registry_path, b"not json")?;
    let invalid = stack.get(&who, "/api/tool-providers").await?;
    anyhow::ensure!(
        invalid.status == 500 && invalid.json["error"] == "Invalid provider registry",
        "invalid registry: {} {}",
        invalid.status,
        invalid.text
    );
    Ok(())
}
