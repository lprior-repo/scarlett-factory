use super::*;
use axum::{
    Json,
    response::{IntoResponse, Response},
    routing::{get, post},
};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

fn authorized(headers: &HeaderMap) -> bool {
    headers
        .get(header::AUTHORIZATION)
        .is_some_and(|v| v == "Bearer fixture-project-key")
        && headers
            .get("x-mastra-project-id")
            .is_some_and(|v| v == "project-51")
        && headers
            .get("x-organization-id")
            .is_some_and(|v| v == "org-51")
}

async fn connections(headers: HeaderMap) -> Response {
    if !authorized(&headers) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    Json(json!({"connections":[
        {"id":"github-1","integrationId":"github","status":"active"},
        {"id":"linear-1","integrationId":"linear","status":"active","accountLabel":"Support"},
        {"id":"linear-2","integrationId":"linear","status":"active"},
        {"id":"scoped","integrationId":"linear","resourceId":"another-user","status":"active"},
        {"id":"mail-1","integrationId":"google-mail","status":"needs_reauth"},
        {"id":"dynamic-1","integrationId":"inventory","status":"active"}
    ]}))
    .into_response()
}

async fn mcp(headers: HeaderMap, Json(message): Json<Value>) -> Response {
    if !authorized(&headers) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let id = &message["id"];
    if message["method"] == "initialize" {
        return ([("mcp-session-id","inventory-session")],Json(json!({"jsonrpc":"2.0","id":id,"result":{"protocolVersion":"2025-06-18","capabilities":{"tools":{}},"serverInfo":{"name":"inventory","version":"1.0"}}}))).into_response();
    }
    if !headers
        .get("mcp-session-id")
        .is_some_and(|v| v == "inventory-session")
        || !headers
            .get("mcp-protocol-version")
            .is_some_and(|v| v == "2025-06-18")
    {
        return StatusCode::BAD_REQUEST.into_response();
    }
    match message["method"].as_str() {
        Some("notifications/initialized") => StatusCode::ACCEPTED.into_response(),
        Some("tools/list") if message["params"]["cursor"].is_null() => {
            Json(json!({"jsonrpc":"2.0","id":id,"result":{"tools":[
            {"name":"lookup","description":"  Find an item.  ","inputSchema":{"type":"object"}},
            {"name":"ui_only","inputSchema":{"type":"object"},"_meta":{"ui":{"visibility":["app"]}}}
        ],"nextCursor":"page-two"}}))
            .into_response()
        }
        Some("tools/list") if message["params"]["cursor"] == "page-two" => {
            let data = json!({"jsonrpc":"2.0","id":id,"result":{"tools":[{"name":"archive","description":"Archive an item.","inputSchema":{"type":"object"}}]}}).to_string();
            let Some((first, second)) = data.split_once(",\"result\":") else {
                return StatusCode::INTERNAL_SERVER_ERROR.into_response();
            };
            (
                [(header::CONTENT_TYPE, "text/event-stream")],
                format!(": ready\rdata: {first},\rdata: \"result\":{second}\r\r"),
            )
                .into_response()
        }
        _ => StatusCode::BAD_REQUEST.into_response(),
    }
}

async fn run_configured() -> TestResult {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}", listener.local_addr()?);
    let closed = Arc::new(AtomicUsize::new(0));
    let sessions = Arc::clone(&closed);
    let app=Router::new()
        .route("/v2/projects/project-51/connections",get(connections))
        .route("/v2/integrations",get(||async{Json(json!({"integrations":[{"id":"linear","displayName":"Linear"},{"id":"inventory","displayName":"Inventory","capabilities":{"mcp":true}}]}))}))
        .route("/v2/connections/dynamic-1/mcp",post(mcp).delete(move |headers:HeaderMap|async move {
            if authorized(&headers) && headers.get("mcp-session-id").is_some_and(|id|id=="inventory-session") { sessions.fetch_add(1,Ordering::SeqCst); }
            StatusCode::NO_CONTENT
        }));
    let service = tokio::spawn(async move { axum::serve(listener, app).await });
    let name = std::thread::current()
        .name()
        .ok_or("unnamed contract")?
        .to_owned();
    let output = timeout(
        Duration::from_secs(60),
        tokio::process::Command::new(std::env::current_exe()?)
            .args(["--exact", &name, "--nocapture"])
            .env_clear()
            .env(
                "PATH",
                std::env::var_os("PATH").ok_or("missing PostgreSQL tool path")?,
            )
            .env("SCARLETT_CONNECT_CONTRACT", &name)
            .env("SCARLETT_PARITY_DISPOSABLE_DB", "yes")
            .env("MASTRA_PLATFORM_SECRET_KEY", "fixture-project-key")
            .env("MASTRA_PROJECT_ID", "project-51")
            .env("MASTRA_ORG_ID", "org-51")
            .env("MASTRA_INTEGRATIONS_API_URL", base)
            .env("MASTRA_SKIP_DOTENV", "true")
            .env("MASTRA_OFFLINE", "true")
            .kill_on_drop(true)
            .output(),
    )
    .await??;
    service.abort();
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success() && stdout.contains("1 passed"),
        "{stdout}\n{stderr}"
    );
    eprint!("{stderr}");
    assert_eq!(closed.load(Ordering::SeqCst), 1);
    Ok(())
}

#[tokio::test]
async fn configured_connect_lists_active_project_tools_and_paginated_mcp_metadata() -> TestResult {
    if std::env::var_os("SCARLETT_CONNECT_CONTRACT").is_none() {
        return run_configured().await;
    }
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let path = "/web/integrations/platform/connect-tools";
    let (status, list) = send(&router, Method::GET, path, None).await?;
    assert_eq!(status, StatusCode::OK, "{list}");
    assert_eq!(list["projectId"], "project-51");
    let rows = list["connections"]
        .as_array()
        .ok_or("expected connections")?;
    assert_eq!(
        rows.iter()
            .map(|r| r["providerName"].as_str())
            .collect::<Vec<_>>(),
        [
            Some("google-mail"),
            Some("Inventory"),
            Some("Linear"),
            Some("Linear")
        ]
    );
    let (status, response) = send(&router, Method::GET, &format!("{path}/tools"), None).await?;
    assert_eq!(status, StatusCode::OK, "{response}");
    let tools = response["tools"].as_array().ok_or("expected tools")?;
    let find = |name: &str| {
        tools
            .iter()
            .find(|t| t["name"] == name)
            .ok_or_else(|| format!("missing {name}"))
    };
    assert_eq!(
        find("inventory_lookup")?,
        &json!({"name":"inventory_lookup","description":"Find an item.","requiresApproval":false})
    );
    assert_eq!(find("inventory_archive")?["excluded"], "destructive");
    assert_eq!(find("linear_archive_issue")?["excluded"], "destructive");
    assert_eq!(
        find("linear_get_issue")?["description"],
        "Retrieve a Linear issue by issue ID.\n\nThis provider has multiple connections; pass connection_name to pick one."
    );
    assert!(
        find("linear__list_connections")?["description"]
            .as_str()
            .is_some_and(|t| t.contains("connection_name"))
    );
    assert!(tools.iter().all(|t| {
        t["name"].as_str().is_some_and(|name| {
            name.starts_with("linear_") || matches!(name, "inventory_lookup" | "inventory_archive")
        })
    }));
    Ok(())
}
