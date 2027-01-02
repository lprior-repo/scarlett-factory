use super::*;

fn required() -> (StatusCode, Value) {
    (
        StatusCode::BAD_REQUEST,
        json!({"error":"Select a project with X-Scarlett-Project.","code":"project_required"}),
    )
}

fn not_found() -> (StatusCode, Value) {
    (
        StatusCode::NOT_FOUND,
        json!({"error":"Project not found.","code":"project_not_found"}),
    )
}

fn unavailable() -> (StatusCode, Value) {
    (
        StatusCode::NOT_IMPLEMENTED,
        json!({"error":"Observability storage domain is not available"}),
    )
}

#[tokio::test]
async fn disabled_aggregate_discovery_and_signals_validate_project_before_availability()
-> TestResult {
    let lab = Lab::disabled().await?;
    let foreign = Uuid::from_u128(0xe500_0000_0000_4000_8000_0000_0000_0005).to_string();
    let project = PROJECT_A.to_string();
    for (method, path, body) in [
        (
            Method::POST,
            "/api/observability/scores/aggregate",
            Some(json!({"scorerId":"acc","aggregation":"sum"})),
        ),
        (
            Method::GET,
            "/api/observability/discovery/metric-names?limit=0",
            None,
        ),
        (Method::GET, "/api/observability/metrics", None),
        (Method::GET, "/api/observability/logs", None),
        (Method::GET, "/api/observability/scores", None),
        (Method::GET, "/api/observability/feedback", None),
    ] {
        for (project, expected) in [
            (None, required()),
            (Some(foreign.as_str()), not_found()),
            (Some(project.as_str()), unavailable()),
        ] {
            let actual = send(&lab.router, method.clone(), path, project, body.clone()).await?;
            assert_eq!(actual, expected, "{method} {path} {project:?}");
        }
    }
    Ok(())
}

#[tokio::test]
async fn disabled_mutations_validate_project_before_body_and_availability() -> TestResult {
    let lab = Lab::disabled().await?;
    let foreign = Uuid::from_u128(0xe500_0000_0000_4000_8000_0000_0000_0005).to_string();
    let project = PROJECT_A.to_string();
    for (method, path) in [
        (Method::POST, "/api/observability/scores"),
        (Method::DELETE, "/api/observability/scores"),
        (Method::POST, "/api/observability/feedback"),
        (Method::DELETE, "/api/observability/feedback"),
        (Method::PUT, "/api/observability/feedback/f1"),
        (Method::POST, "/api/observability/traces/delete"),
        (Method::POST, "/api/observability/traces/score"),
    ] {
        for (project, expected) in [(None, required()), (Some(foreign.as_str()), not_found())] {
            let actual = send(
                &lab.router,
                method.clone(),
                path,
                project,
                Some(json!({"invalid":"body"})),
            )
            .await?;
            assert_eq!(actual, expected, "{method} {path} {project:?}");
        }
        let body = if path == "/api/observability/traces/delete" {
            json!({"traceIds":["trace-disabled"]})
        } else {
            json!({})
        };
        assert_eq!(
            send(
                &lab.router,
                method.clone(),
                path,
                Some(&project),
                Some(body)
            )
            .await?,
            unavailable(),
            "{method} {path}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn disabled_mutation_project_precedes_oversized_body() -> TestResult {
    let lab = Lab::disabled().await?;
    let foreign = Uuid::from_u128(0xe500_0000_0000_4000_8000_0000_0000_0005).to_string();
    let oversized = json!({"value": "x".repeat(super::super::factory_scarlett_api_observability::QUERY_BODY_LIMIT)});
    let actual = send(
        &lab.router,
        Method::POST,
        "/api/observability/scores/aggregate",
        Some(&foreign),
        Some(oversized),
    )
    .await?;
    assert_eq!(actual, not_found());
    Ok(())
}

#[tokio::test]
async fn disabled_legacy_logs_validate_project_before_empty_response() -> TestResult {
    let lab = Lab::disabled().await?;
    let foreign = Uuid::from_u128(0xe500_0000_0000_4000_8000_0000_0000_0005).to_string();
    for path in [
        "/api/logs?transportId=postgres",
        "/api/logs?transportId=postgres&logLevel=invalid",
        "/api/logs?transportId=other&filters=no-match",
    ] {
        assert_eq!(
            send(&lab.router, Method::GET, path, None, None).await?,
            required()
        );
        assert_eq!(
            send(&lab.router, Method::GET, path, Some(&foreign), None).await?,
            not_found()
        );
        let project = PROJECT_A.to_string();
        let (status, body) = send(&lab.router, Method::GET, path, Some(&project), None).await?;
        if path.contains("logLevel=invalid") {
            assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        } else {
            assert_eq!(status, StatusCode::OK, "{body}");
            assert_eq!(body["logs"], json!([]));
            assert_eq!(body["total"], 0);
        }
    }
    Ok(())
}

#[tokio::test]
async fn enabled_legacy_logs_validate_project_and_keep_empty_results_scoped() -> TestResult {
    let lab = Lab::start().await?;
    let foreign = Uuid::from_u128(0xe500_0000_0000_4000_8000_0000_0000_0005).to_string();
    for path in [
        "/api/logs?transportId=postgres",
        "/api/logs?transportId=other",
    ] {
        assert_eq!(
            send(&lab.router, Method::GET, path, None, None).await?,
            required()
        );
        assert_eq!(
            send(&lab.router, Method::GET, path, Some(&foreign), None).await?,
            not_found()
        );
        let project = PROJECT_A.to_string();
        let (status, body) = send(&lab.router, Method::GET, path, Some(&project), None).await?;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["logs"], json!([]));
        assert_eq!(body["total"], 0);
    }
    Ok(())
}
