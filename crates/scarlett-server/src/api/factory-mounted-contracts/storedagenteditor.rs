use super::*;

#[tokio::test]
async fn mounted_stored_agent_preview_uses_scoped_draft_blocks_rules_and_variables() -> TestResult {
    use crate::units::factory_scarlett_api_conversations::ConversationScope;

    let fx = fixture().await?;
    let scoped = stored_router(&fx)
        .await?
        .layer(axum::Extension(ConversationScope(
            "mounted-resource".to_owned(),
        )));

    let id = "mounted-preview-scoped-block";
    let (status, created) = send(
        &scoped,
        Method::POST,
        "/api/stored/prompt-blocks",
        Some(json!({
            "id":id,
            "name":"Draft preview",
            "content":"Admin {{user.name}} {{unknown}} {{missing || 'fallback'}}",
            "rules":{"operator":"AND","conditions":[{"field":"user.role","operator":"equals","value":"admin"}]}
        })),
    ).await?;
    assert_eq!(status, StatusCode::OK, "{created}");
    assert_eq!(created["status"], "draft");

    let (status, preview) = send(
        &scoped,
        Method::POST,
        "/api/stored/agents/preview-instructions",
        Some(json!({"blocks":[
            {"type":"text","content":"Hello {{user.name}}"},
            {"type":"prompt_block_ref","id":id},
            {"type":"prompt_block_ref","id":"missing-prompt-block"},
            {"type":"prompt_block_ref","id":id,"rules":{"operator":"AND","conditions":[{"field":"user.role","operator":"equals","value":"guest"}]}},
            {"type":"prompt_block","content":"First {{items.0.name}} of {{items.length}}","rules":{"operator":"AND","conditions":[{"field":"items.length","operator":"greater_than","value":0},{"field":"items.0.name","operator":"equals","value":"Ada"}]}}
        ],"context":{"user":{"role":"admin","name":"Ada"},"items":[{"name":"Ada"}]}})),
    ).await?;
    assert_eq!(status, StatusCode::OK, "{preview}");
    assert_eq!(
        preview["result"],
        "Hello Ada\n\nAdmin Ada {{unknown}} fallback\n\nFirst Ada of 1"
    );

    let (_, not_matched) = send(
        &scoped,
        Method::POST,
        "/api/stored/agents/preview-instructions",
        Some(json!({"blocks":[{"type":"prompt_block_ref","id":id}],"context":{"user":{"role":"guest","name":"Grace"}}})),
    ).await?;
    assert_eq!(not_matched["result"], "");

    let default_scope = stored_router(&fx).await?;
    let (_, other_scope) = send(
        &default_scope,
        Method::POST,
        "/api/stored/agents/preview-instructions",
        Some(json!({"blocks":[{"type":"prompt_block_ref","id":id}],"context":{"user":{"role":"admin","name":"Ada"}}})),
    )
    .await?;
    assert_eq!(other_scope["result"], "");
    Ok(())
}

#[tokio::test]
async fn mounted_stored_agent_change_request_calls_provider_and_returns_provider_result()
-> TestResult {
    use axum::{Json, Router, extract::State, routing::post};
    use std::sync::Arc;
    use tokio::sync::Mutex;

    let fx = fixture().await?;
    let captured = Arc::new(Mutex::new(Vec::<Value>::new()));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let endpoint = format!("http://{}/v1", listener.local_addr()?);
    let provider = Router::new()
        .route(
            "/v1/server/source-storage/github/change-requests",
            post(
                |State(captured): State<Arc<Mutex<Vec<Value>>>>, headers:HeaderMap, Json(input): Json<Value>| async move {
                    assert_eq!(headers[header::AUTHORIZATION], "Bearer mounted-provider-token");
                    captured.lock().await.push(input);
                    Json(json!({"id":42,"url":"https://github.com/example/repo/pull/42","ref":"scarlett/mounted-change-agent"}))
                },
            ),
        )
        .with_state(Arc::clone(&captured));
    let server = tokio::spawn(async move { axum::serve(listener, provider).await });
    let editor = crate::units::factory_scarlett_api_stored_agents::editor::StoredAgentEditor::from_source_control(
        &endpoint,
        "mounted-provider-token",
        "./scarlett/editor",
    )
    .ok_or("test source provider")?;
    let router = stored_router(&fx).await?.layer(axum::Extension(editor));

    let id = "mounted-change-agent";
    let (status, created) = send(
        &router,
        Method::POST,
        "/api/stored/agents",
        Some(json!({
            "id":id,
            "name":"Mounted change agent",
            "instructions":"Persisted instructions",
            "model":{"provider":"openai","name":"gpt-4o-mini"},
            "autoPublish":true
        })),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{created}");

    let change_path = format!("/api/stored/agents/{id}/change-request");
    let (status, result) = send(
        &router,
        Method::POST,
        &change_path,
        Some(json!({"changeMessage":"  make change\n please ","userName":"Ada   Lovelace"})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{result}");
    assert_eq!(
        result,
        json!({"id":42,"url":"https://github.com/example/repo/pull/42","ref":"scarlett/mounted-change-agent"})
    );
    let requests = captured.lock().await;
    assert_eq!(requests.len(), 1);
    assert_eq!(
        requests[0]["title"],
        "Update mounted-change-agent agent override"
    );
    assert_eq!(
        requests[0]["body"],
        "Updates agents/mounted-change-agent.json from Scarlett Studio."
    );
    assert_eq!(requests[0]["headRef"], "scarlett/mounted-change-agent");
    assert_eq!(
        requests[0]["files"],
        json!([{
            "path":"scarlett/editor/agents/mounted-change-agent.json",
            "content":"{\n  \"description\": null,\n  \"instructions\": \"Persisted instructions\",\n  \"model\": {\n    \"name\": \"gpt-4o-mini\",\n    \"provider\": \"openai\"\n  },\n  \"name\": \"Mounted change agent\"\n}\n",
            "message":"make change please by Ada Lovelace"
        }])
    );
    drop(requests);

    let (status, inspected) = send(
        &router,
        Method::POST,
        &change_path,
        Some(json!({"inspectOnly":true})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{inspected}");
    let requests = captured.lock().await;
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[1]["files"], json!([]));
    assert!(requests[1].get("body").is_none());
    drop(requests);
    let (status, missing) = send(
        &router,
        Method::POST,
        "/api/stored/agents/no-such-agent/change-request",
        Some(json!({"changeMessage":"Missing"})),
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{missing}");
    assert_eq!(captured.lock().await.len(), 2);
    server.abort();
    Ok(())
}

type Captured = std::sync::Arc<std::sync::Mutex<Vec<(HeaderMap, Value)>>>;

async fn capture_change_request(
    axum::extract::State(captured): axum::extract::State<Captured>,
    headers: HeaderMap,
    axum::Json(input): axum::Json<Value>,
) -> axum::Json<Value> {
    if let Ok(mut captured) = captured.lock() {
        captured.push((headers, input));
    }
    axum::Json(json!({
        "id":7,
        "url":"https://github.com/example/repo/pull/7",
        "ref":"scarlett/operator-change-agent"
    }))
}

async fn loopback_change_request_service()
-> TestResult<(String, Captured, tokio::task::JoinHandle<()>)> {
    let captured = Captured::default();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}/v1", listener.local_addr()?);
    let service = Router::new()
        .route(
            "/v1/server/source-storage/github/change-requests",
            axum::routing::post(capture_change_request),
        )
        .with_state(std::sync::Arc::clone(&captured));
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, service).await;
    });
    Ok((base, captured, task))
}

/// Re-runs the calling contract in a child process whose launch environment is exactly
/// `settings`, so the route reads its configuration the way a production start does.
async fn run_with_launch_settings(settings: &[(&str, &str)]) -> TestResult<std::process::Output> {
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
            .env("SCARLETT_LOOPBACK_CONTRACT", &name)
            .env("SCARLETT_SKIP_DOTENV", "true")
            .env("SCARLETT_OFFLINE", "true")
            .envs(settings.iter().copied())
            .kill_on_drop(true)
            .output(),
    )
    .await??;
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success() && stdout.contains("1 passed"),
        "{stdout}\n{stderr}"
    );
    Ok(output)
}

async fn create_agent(router: &Router, id: &str) -> TestResult {
    let (status, created) = send(
        router,
        Method::POST,
        "/api/stored/agents",
        Some(json!({
            "id":id,
            "name":"Operator change agent",
            "instructions":"Persisted instructions",
            "model":{"provider":"openai","name":"gpt-4o-mini"},
            "autoPublish":true
        })),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{created}");
    Ok(())
}

#[tokio::test]
async fn mounted_stored_agent_change_request_uses_operator_settings_from_the_launch_environment()
-> TestResult {
    const TOKEN: &str = "operator-scoped-change-token";
    const ID: &str = "operator-change-agent";
    if std::env::var_os("SCARLETT_LOOPBACK_CONTRACT").is_none() {
        let (base, requests, service) = loopback_change_request_service().await?;
        let output = run_with_launch_settings(&[
            ("SCARLETT_STORED_AGENT_CHANGE_REQUEST_URL", base.as_str()),
            ("SCARLETT_STORED_AGENT_CHANGE_REQUEST_TOKEN", TOKEN),
            (
                "SCARLETT_STORED_AGENT_CHANGE_REQUEST_PATH_PREFIX",
                "./operator/editor",
            ),
        ])
        .await?;
        service.abort();
        let printed = format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(
            !printed.contains(TOKEN),
            "the change-request token reached process output"
        );
        let requests = requests.lock().map_err(|error| error.to_string())?;
        assert_eq!(requests.len(), 1);
        let (headers, payload) = &requests[0];
        assert_eq!(
            headers[header::AUTHORIZATION].to_str()?,
            format!("Bearer {TOKEN}")
        );
        assert_eq!(payload["headRef"], "scarlett/operator-change-agent");
        assert_eq!(
            payload["files"][0]["path"],
            "operator/editor/agents/operator-change-agent.json"
        );
        return Ok(());
    }
    let fx = fixture().await?;
    let router = stored_router(&fx).await?;
    create_agent(&router, ID).await?;
    let (status, result) = send(
        &router,
        Method::POST,
        &format!("/api/stored/agents/{ID}/change-request"),
        Some(json!({"changeMessage":"Operator change","userName":"Ada"})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{result}");
    assert_eq!(
        result,
        json!({"id":7,"url":"https://github.com/example/repo/pull/7","ref":"scarlett/operator-change-agent"})
    );
    Ok(())
}

#[tokio::test]
async fn mounted_stored_agent_change_request_ignores_hosted_scarlett_settings() -> TestResult {
    const ID: &str = "legacy-change-agent";
    if std::env::var_os("SCARLETT_LOOPBACK_CONTRACT").is_none() {
        let (base, requests, service) = loopback_change_request_service().await?;
        run_with_launch_settings(&[
            ("SCARLETT_SOURCE_PROVIDER", "github"),
            ("SCARLETT_SOURCE_PROVIDER_ENDPOINT", base.as_str()),
            ("SCARLETT_SHARED_API_URL", base.as_str()),
            ("SCARLETT_CLOUD_API_ENDPOINT", base.as_str()),
            ("SCARLETT_PLATFORM_ACCESS_TOKEN", "legacy-platform-token"),
            ("SCARLETT_CLOUD_ACCESS_TOKEN", "legacy-cloud-token"),
            ("SCARLETT_SOURCE_STORAGE_PATH_PREFIX", "legacy/editor"),
        ])
        .await?;
        service.abort();
        assert!(
            requests
                .lock()
                .map_err(|error| error.to_string())?
                .is_empty(),
            "hosted Scarlett settings reached a change-request service"
        );
        return Ok(());
    }
    let fx = fixture().await?;
    let router = stored_router(&fx).await?;
    create_agent(&router, ID).await?;
    let (status, refused) = send(
        &router,
        Method::POST,
        &format!("/api/stored/agents/{ID}/change-request"),
        Some(json!({"changeMessage":"Legacy"})),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{refused}");
    assert_eq!(
        refused["error"],
        "Source control provider cannot open change requests"
    );
    Ok(())
}

#[tokio::test]
async fn stored_reads_and_preview_run_with_a_read_only_pool() -> TestResult {
    use crate::units::factory_scarlett_api_conversations::ConversationScope;
    use std::str::FromStr;

    let fx = fixture().await?;
    let setup = stored_router(&fx)
        .await?
        .layer(axum::Extension(ConversationScope(
            "read-only-stored".to_owned(),
        )));
    let (status, created) = send(
        &setup,
        Method::POST,
        "/api/stored/prompt-blocks",
        Some(json!({
            "id":"read-only-preview-block",
            "name":"Read only preview",
            "content":"resolved instructions"
        })),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{created}");

    let options = sqlx::postgres::PgConnectOptions::from_str(&fx.url)?
        .options([("default_transaction_read_only", "on")]);
    let pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(2)
        .connect_with(options)
        .await?;
    let mut storage =
        crate::units::factory_scarlett_api_agent_controller::test_support::storage_at(&fx.url);
    storage.pool = pool;
    let router = crate::units::test_app(storage).layer(axum::Extension(ConversationScope(
        "read-only-stored".to_owned(),
    )));

    for (method, path, body) in [
        (Method::GET, "/api/stored/agents", None),
        (
            Method::POST,
            "/api/stored/agents/preview-instructions",
            Some(json!({"blocks":[{"type":"prompt_block_ref","id":"read-only-preview-block"}]})),
        ),
        (Method::GET, "/api/stored/mcp-clients", None),
        (Method::GET, "/api/stored/prompt-blocks", None),
        (Method::GET, "/api/stored/scorers", None),
        (Method::GET, "/api/stored/skills", None),
        (Method::GET, "/api/stored/workflows", None),
        (Method::GET, "/api/stored/workspaces", None),
    ] {
        let (status, body) = send(&router, method, path, body).await?;
        assert_eq!(status, StatusCode::OK, "{path}: {body}");
    }
    Ok(())
}
