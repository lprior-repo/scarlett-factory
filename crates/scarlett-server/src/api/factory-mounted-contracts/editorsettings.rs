use super::*;

#[tokio::test]
async fn editor_settings_and_available_models_use_existing_configuration() -> TestResult {
    const CHILD: &str = "SCARLETT_AVAILABLE_MODELS_CHILD";
    if std::env::var_os(CHILD).is_none() {
        let (_, module) = module_path!()
            .split_once("::")
            .ok_or("missing test module path")?;
        let test_name =
            format!("{module}::editor_settings_and_available_models_use_existing_configuration");
        let output = timeout(
            Duration::from_secs(60),
            tokio::process::Command::new(std::env::current_exe()?)
                .args(["--exact", &test_name, "--nocapture"])
                .env_clear()
                .env(
                    "PATH",
                    std::env::var_os("PATH").ok_or("missing PostgreSQL tool path")?,
                )
                .env(CHILD, "true")
                .env("OPENAI_API_KEY", "available-models-test-key")
                .env("SCARLETT_SKIP_DOTENV", "true")
                .env("SCARLETT_OFFLINE", "true")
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
        return Ok(());
    }
    let fx = fixture().await?;
    let router = router_for(&fx).await?;

    let (status, builder_settings) =
        send(&router, Method::GET, "/api/editor/builder/settings", None).await?;
    assert_eq!(status, StatusCode::OK, "{builder_settings}");
    assert_eq!(
        builder_settings,
        json!({"enabled":false,"modelPolicy":{"active":false}})
    );

    let (status, workflow_settings) = send(
        &router,
        Method::GET,
        "/api/editor/workflow-builder/settings",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{workflow_settings}");
    assert_eq!(workflow_settings, json!({"enabled":false}));

    let (status, agents) = send(&router, Method::GET, "/api/agents/providers", None).await?;
    assert_eq!(status, StatusCode::OK, "{agents}");
    let expected = agents["providers"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|provider| provider["connected"] == true)
        .cloned()
        .collect::<Vec<_>>();
    let (status, available) = send(
        &router,
        Method::GET,
        "/api/editor/builder/models/available",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{available}");
    assert_eq!(available["providers"], json!(expected));
    let providers = available["providers"]
        .as_array()
        .ok_or("available providers is not an array")?;
    assert!(!providers.is_empty(), "configured provider was omitted");
    assert!(
        providers
            .iter()
            .all(|provider| provider["connected"] == true)
    );
    let openai = providers
        .iter()
        .find(|provider| provider["id"] == "openai")
        .ok_or("connected OpenAI provider was omitted")?;
    assert_eq!(openai["envVar"], "OPENAI_API_KEY");
    assert!(
        !openai["models"]
            .as_array()
            .ok_or("OpenAI models is not an array")?
            .is_empty()
    );
    Ok(())
}

#[tokio::test]
async fn workflow_builder_stream_valid_body_returns_disabled_error_without_provider_call()
-> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;

    let (status, invalid_body) = send(
        &router,
        Method::POST,
        "/api/editor/workflow-builder/stream",
        Some(json!({})),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{invalid_body}");
    assert_eq!(
        invalid_body,
        json!({
            "error":"Invalid request body",
            "issues":[{"field":"messages","message":"Invalid input"}]
        })
    );

    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    let provider_calls = Arc::new(AtomicUsize::new(0));
    let calls = Arc::clone(&provider_calls);
    let provider = Router::new().route(
        "/v1/responses",
        axum::routing::post(move |axum::Json(_input): axum::Json<Value>| {
            let calls = Arc::clone(&calls);
            async move {
                calls.fetch_add(1, Ordering::SeqCst);
                (StatusCode::SERVICE_UNAVAILABLE, "unexpected provider call")
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}/v1", listener.local_addr()?);
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, provider).await;
    });
    let router = router.layer(axum::Extension(
        crate::units::factory_scarlett_api_agent_generate::ProviderEndpointOverride {
            base,
            key: "local-test-key".to_owned(),
        },
    ));

    let result = send(
        &router,
        Method::POST,
        "/api/editor/workflow-builder/stream",
        Some(json!({"messages":[{"role":"user","content":"Create a workflow"}],"model":"openai/gpt-4o-mini"})),
    )
    .await;
    server.abort();
    let (status, disabled) = result?;
    assert_eq!(
        provider_calls.load(Ordering::SeqCst),
        0,
        "disabled workflow builder must not contact the configured provider"
    );
    assert_eq!(status, StatusCode::NOT_FOUND, "{disabled}");
    assert_eq!(disabled, json!({"error":"Workflow builder is not enabled"}));
    Ok(())
}
