use super::*;
use axum::body::{Body, to_bytes};
use axum::http::{Request, header};

#[tokio::test]
async fn health_and_readiness_return_json_contracts() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;

    let (status, headers, health) = raw(&router, Method::GET, "/health", None).await?;
    assert_eq!(status, StatusCode::OK, "{health:?}");
    assert_eq!(headers[header::CONTENT_TYPE], "application/json");
    assert_eq!(
        serde_json::from_slice::<Value>(&health)?,
        json!({"success":true,"status":"ok","mode":"normal","run_engine":{"status":"running","error":null}})
    );

    assert_dispatcher_inactive(&router).await?;

    let mut storage = crate::units::agent_controller::test_support::storage_at(&fx.url);
    storage.pool = fx.pool.clone();
    storage.dispatch_enabled = true;
    let pause_dir = tempfile::tempdir()?;
    let pause_file = pause_dir.path().join("pause");
    storage.dispatch_pause =
        scarlett_runtime::dispatcher::pause::DispatchPause::at(pause_file.clone());
    let (stop, shutdown) = tokio::sync::watch::channel(false);
    let runtime = crate::units::DispatchRuntime::new(fx.pool.clone(), shutdown.clone());
    let feed = std::sync::Arc::new(crate::units::Feed::default());
    let worker = tokio::spawn(runtime.clone().run(storage.clone(), feed.clone(), shutdown));
    let router = crate::units::router(
        storage,
        feed,
        std::sync::Arc::new(tokio::sync::Notify::new()),
        crate::units::Original::Disabled,
        runtime,
    )
    .layer(axum::Extension(worker.abort_handle()));
    let (status, headers, ready) = raw(&router, Method::GET, "/ready", None).await?;
    assert_eq!(status, StatusCode::OK, "{ready:?}");
    assert_eq!(headers[header::CONTENT_TYPE], "application/json");
    assert_eq!(
        serde_json::from_slice::<Value>(&ready)?,
        json!({"status":"ready","dispatch_paused":false})
    );
    std::fs::write(&pause_file, b"")?;
    let (status, _, paused) = raw(&router, Method::GET, "/ready", None).await?;
    assert_eq!(status, StatusCode::OK, "pausing must not change readiness");
    assert_eq!(
        serde_json::from_slice::<Value>(&paused)?,
        json!({"status":"ready","dispatch_paused":true})
    );
    std::fs::remove_file(&pause_file)?;
    let (_, _, resumed) = raw(&router, Method::GET, "/ready", None).await?;
    assert_eq!(
        serde_json::from_slice::<Value>(&resumed)?,
        json!({"status":"ready","dispatch_paused":false})
    );
    stop.send(true)?;
    timeout(Duration::from_secs(5), worker).await??;
    assert_dispatcher_inactive(&router).await
}

async fn assert_dispatcher_inactive(router: &Router) -> TestResult {
    let (status, headers, body) = raw(router, Method::GET, "/ready", None).await?;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body:?}");
    assert_eq!(headers[header::CONTENT_TYPE], "application/json");
    assert_eq!(
        serde_json::from_slice::<Value>(&body)?,
        json!({"status":"unavailable","reason":"dispatcher_inactive","dispatch_paused":false})
    );
    Ok(())
}

#[tokio::test]
async fn health_reflects_origin_in_cors_headers() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let request = Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method(Method::GET)
        .uri("/health")
        .header(header::HOST, "localhost")
        .header(header::ORIGIN, "http://localhost:5173")
        .body(Body::empty())?;
    let response = router.clone().oneshot(request).await?;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response.headers()[header::ACCESS_CONTROL_ALLOW_ORIGIN],
        "http://localhost:5173"
    );
    assert_eq!(response.headers()[header::VARY], "Origin");
    assert_eq!(response.headers()[header::CONTENT_TYPE], "application/json");
    let body = to_bytes(response.into_body(), 1024).await?;
    assert_eq!(
        serde_json::from_slice::<Value>(&body)?,
        json!({"success":true,"status":"ok","mode":"normal","run_engine":{"status":"running","error":null}})
    );
    Ok(())
}

#[tokio::test]
async fn verification_reports_disabled_service_without_starting_review() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let project = "a1000000-0000-4000-8000-000000000001";
    sqlx::query(
        "INSERT INTO projects (id, org_id, created_by, name, created_at, updated_at) VALUES ($1::uuid, 'local', 'local', 'Verification', now(), now())",
    )
    .bind(project)
    .execute(&fx.pool)
    .await?;
    let expected = json!({
        "enabled": false,
        "running": false,
        "certificate": null,
        "error": null
    });

    let (status, headers, body) = raw_project(
        &router,
        Method::GET,
        "/web/verification",
        Some(project),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body:?}");
    assert_eq!(headers[header::CONTENT_TYPE], "application/json");
    assert_eq!(serde_json::from_slice::<Value>(&body)?, expected);

    let disabled = router_without_local_store(&fx);
    let (status, headers, body) = raw_project(
        &disabled,
        Method::POST,
        "/web/verification/review",
        Some(project),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_IMPLEMENTED, "{body:?}");
    assert_eq!(
        serde_json::from_slice::<Value>(&body)?,
        json!({"error":"Observability storage domain is not available"})
    );

    let (status, headers, body) = raw_project(
        &router,
        Method::POST,
        "/web/verification/review",
        Some(project),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body:?}");
    assert_eq!(headers[header::CONTENT_TYPE], "application/json");
    assert_eq!(serde_json::from_slice::<Value>(&body)?, expected);

    let (status, headers, body) = raw_project(
        &router,
        Method::GET,
        "/web/verification",
        Some(project),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers[header::CONTENT_TYPE], "application/json");
    assert_eq!(serde_json::from_slice::<Value>(&body)?, expected);
    Ok(())
}

#[tokio::test]
async fn verification_scope_failure_is_returned_without_null_telemetry() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let foreign = "e5000000-0000-4000-8000-000000000005";
    for method in [Method::GET, Method::POST] {
        let path = if method == Method::GET {
            "/web/verification"
        } else {
            "/web/verification/review"
        };
        for (project, status, code) in [
            (None, StatusCode::BAD_REQUEST, "project_required"),
            (Some(foreign), StatusCode::NOT_FOUND, "project_not_found"),
        ] {
            let (actual, _, body) =
                raw_project(&router, method.clone(), path, project, None).await?;
            assert_eq!(actual, status, "{body:?}");
            let body: Value = serde_json::from_slice(&body)?;
            assert_eq!(body["code"], code);
            let events: i64 =
                sqlx::query_scalar("SELECT count(*) FROM scarlett_observability_events")
                    .fetch_one(&fx.pool)
                    .await?;
            let spans: i64 = sqlx::query_scalar("SELECT count(*) FROM scarlett_ai_spans")
                .fetch_one(&fx.pool)
                .await?;
            let rejections: i64 =
                sqlx::query_scalar("SELECT count(*) FROM factory_verification_rejections")
                    .fetch_one(&fx.pool)
                    .await?;
            assert_eq!((events, spans, rejections), (0, 0, 0));
        }
    }
    Ok(())
}

#[tokio::test]
async fn disabled_discovery_scope_precedes_metric_query_validation() -> TestResult {
    let fx = fixture().await?;
    let router = router_without_local_store(&fx);
    let project = "a1000000-0000-4000-8000-000000000001";
    let foreign = "e5000000-0000-4000-8000-000000000005";
    sqlx::query("INSERT INTO projects (id, org_id, created_by, name, created_at, updated_at) VALUES ($1::uuid, 'local', 'local', 'Discovery', now(), now())")
        .bind(project)
        .execute(&fx.pool)
        .await?;
    let path = "/api/observability/discovery/metric-names?limit=0";
    for (selected, expected, code) in [
        (None, StatusCode::BAD_REQUEST, "project_required"),
        (Some(foreign), StatusCode::NOT_FOUND, "project_not_found"),
    ] {
        let (status, _, body) = raw_project(&router, Method::GET, path, selected, None).await?;
        assert_eq!(status, expected, "{body:?}");
        let body: Value = serde_json::from_slice(&body)?;
        assert_eq!(body["code"], code);
    }
    let (status, _, body) = raw_project(&router, Method::GET, path, Some(project), None).await?;
    assert_eq!(status, StatusCode::NOT_IMPLEMENTED, "{body:?}");
    assert_eq!(
        serde_json::from_slice::<Value>(&body)?,
        json!({"error":"Observability storage domain is not available"})
    );
    Ok(())
}

#[tokio::test]
async fn local_auth_me_returns_local_user_identity() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;

    let (status, headers, user) = raw(&router, Method::GET, "/auth/me", None).await?;
    assert_eq!(status, StatusCode::OK, "{user:?}");
    assert_eq!(headers[header::CONTENT_TYPE], "application/json");
    assert_eq!(
        serde_json::from_slice::<Value>(&user)?,
        json!({
            "authenticated": true,
            "telemetryEnabled": false,
            "user": {
                "userId": "local",
                "name": "Local user",
                "organizationId": "local"
            },
            "provider": "local",
            "builderAccess": {
                "canWriteAgents": true,
                "canWriteSkills": true,
                "canUseFavorites": true,
                "canReadInfrastructure": true
            }
        })
    );
    Ok(())
}

#[tokio::test]
async fn missing_mcp_server_transport_suffix_returns_structured_not_found() -> TestResult {
    let fx = fixture().await?;
    let router = mcp_authenticated(&fx, router_for(&fx).await?, MCP_TEST_PROJECT).await?;

    let (status, headers, body) =
        raw(&router, Method::GET, "/api/mcp/no-such-server/mcp", None).await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body:?}");
    assert_eq!(headers[header::CONTENT_TYPE], "application/json");
    assert_eq!(
        serde_json::from_slice::<Value>(&body)?,
        json!({"error":"MCP server 'no-such-server' not found"})
    );
    Ok(())
}
