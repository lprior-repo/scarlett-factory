use super::*;

const SCOPED: &[(Method, &str)] = &[
    (Method::GET, "/api/observability/metrics"),
    (Method::GET, "/api/observability/logs"),
    (Method::GET, "/api/observability/scores"),
    (Method::GET, "/api/observability/feedback"),
    (Method::GET, "/api/observability/scores?mode=delta"),
    (Method::POST, "/api/observability/scores"),
    (Method::DELETE, "/api/observability/scores"),
    (Method::GET, "/api/observability/scores/s1"),
    (Method::POST, "/api/observability/feedback"),
    (Method::DELETE, "/api/observability/feedback"),
    (Method::GET, "/api/observability/feedback/f1"),
    (Method::PUT, "/api/observability/feedback/f1"),
    (
        Method::PATCH,
        "/api/observability/feedback/f1/review-status",
    ),
    (Method::POST, "/api/observability/metrics/aggregate"),
    (Method::POST, "/api/observability/metrics/breakdown"),
    (Method::POST, "/api/observability/metrics/timeseries"),
    (Method::POST, "/api/observability/metrics/percentiles"),
    (Method::POST, "/api/observability/scores/aggregate"),
    (Method::POST, "/api/observability/scores/breakdown"),
    (Method::POST, "/api/observability/scores/timeseries"),
    (Method::POST, "/api/observability/scores/percentiles"),
    (Method::POST, "/api/observability/feedback/aggregate"),
    (Method::POST, "/api/observability/feedback/breakdown"),
    (Method::POST, "/api/observability/feedback/timeseries"),
    (Method::POST, "/api/observability/feedback/percentiles"),
    (Method::GET, "/api/observability/discovery/metric-names"),
    (
        Method::GET,
        "/api/observability/discovery/metric-label-keys",
    ),
    (
        Method::GET,
        "/api/observability/discovery/metric-label-values",
    ),
    (Method::GET, "/api/observability/discovery/entity-types"),
    (Method::GET, "/api/observability/discovery/entity-names"),
    (Method::GET, "/api/observability/discovery/service-names"),
    (Method::GET, "/api/observability/discovery/environments"),
    (Method::GET, "/api/observability/discovery/tags"),
    (Method::GET, "/api/logs?transportId=postgres"),
    (Method::GET, "/api/logs?transportId=other"),
    (Method::GET, "/api/logs/run-1?transportId=postgres"),
];

#[tokio::test]
async fn every_signal_operation_requires_a_known_project() -> TestResult {
    let lab = Lab::start().await?;
    let peer = Uuid::from_u128(0xc300_0000_0000_4000_8000_0000_0000_0003);
    insert_project(lab.pool(), peer, "peer").await?;
    let peer = peer.to_string();
    let absent = Uuid::from_u128(0xd400_0000_0000_4000_8000_0000_0000_0004).to_string();
    let required = (
        StatusCode::BAD_REQUEST,
        json!({"error":"Select a project with X-Scarlett-Project.","code":"project_required"}),
    );
    let not_found = (
        StatusCode::NOT_FOUND,
        json!({"error":"Project not found.","code":"project_not_found"}),
    );
    for (method, path) in SCOPED {
        for (project, expected) in [
            (None, &required),
            (Some("not-a-project"), &not_found),
            (Some(absent.as_str()), &not_found),
            (Some(peer.as_str()), &not_found),
        ] {
            let body = (*method != Method::GET).then(|| json!({}));
            let actual = send(&lab.router, method.clone(), path, project, body).await?;
            assert_eq!(actual, *expected, "{method} {path} {project:?}");
        }
    }
    Ok(())
}

#[tokio::test]
async fn capabilities_advertise_the_served_signals() -> TestResult {
    let lab = Lab::start().await?;
    let body = lab
        .get(PROJECT_A, "/api/observability/capabilities")
        .await?;
    assert_eq!(body["observabilityStorageType"], "pg");
    for flag in [
        "metrics",
        "logs",
        "feedback",
        "feedbackReplacement",
        "deltaPolling",
    ] {
        assert_eq!(body["capabilities"][flag], true, "{flag}");
    }
    assert_eq!(
        body["capabilities"]["scores"],
        json!({"list":true,"aggregate":true,"breakdown":true,"timeseries":true,"percentiles":true})
    );
    assert_eq!(
        body["capabilities"]["discovery"],
        json!({"entityNames":true,"entityTypes":true,"environments":true,"metrics":true,"serviceNames":true,"tags":true})
    );
    Ok(())
}

#[tokio::test]
async fn a_recorded_review_belongs_to_its_project() -> TestResult {
    let lab = Lab::start().await?;
    crate::units::observability_store::record_review_for(
        lab.pool(),
        PROJECT_A,
        "local",
        "local",
        std::time::SystemTime::now().into(),
        &json!({"approved":true}),
    )
    .await?;
    for (project, total) in [(PROJECT_A, 1), (PROJECT_B, 0)] {
        for signal in ["metrics", "logs", "scores"] {
            let body = lab
                .get(project, &format!("/api/observability/{signal}"))
                .await?;
            assert_eq!(body["pagination"]["total"], total, "{signal} {project}");
        }
        let types = lab
            .get(project, "/api/observability/discovery/entity-types")
            .await?;
        let expected = if total == 1 {
            json!(["workflow_run"])
        } else {
            json!([])
        };
        assert_eq!(types["entityTypes"], expected);
    }
    let certificate: Value = sqlx::query_scalar(
        r#"SELECT output FROM scarlett_ai_spans
           WHERE name = 'Verification review' AND project_id = $1"#,
    )
    .bind(PROJECT_A)
    .fetch_one(lab.pool())
    .await?;
    assert_eq!(certificate["approved"], true);
    let stored: i64 = sqlx::query_scalar(
        r#"SELECT count(*) FROM scarlett_scorers
           WHERE "scorerId" = 'verified-factory' AND "projectId" = $1"#,
    )
    .bind(PROJECT_A.to_string())
    .fetch_one(lab.pool())
    .await?;
    assert_eq!(stored, 1, "the review score carries the caller project");
    Ok(())
}
