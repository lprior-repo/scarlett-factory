use axum::{body::Body, http::StatusCode};
use serde_json::json;

use super::{Fixture, TestResult, fb, send, timeseries};

#[tokio::test]
async fn budget_excess_fails_explicitly_after_valid_schema() -> TestResult<()> {
    let f = Fixture::start().await?;
    let router = f.router(true);
    sqlx::query(
        "INSERT INTO scarlett_observability_events (kind,id,timestamp,payload,project_id) \
         SELECT 'feedback', 'bulk-'||g, '2026-01-01T00:00:00Z'::timestamptz + make_interval(days => g::int), \
               jsonb_build_object('feedbackType','judge','value', g::float8), \
               '00000000-0000-4000-8000-000000000001'::uuid \
        FROM generate_series(1, 100002) g",
    )
    .execute(&f.pool)
    .await?;
    let body = json!({"feedbackType":"judge","interval":"1d","aggregation":"sum"});
    let (status, result) = send(&router, Body::from(body.to_string()), None).await?;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{result}");
    assert_eq!(
        result,
        json!({"error":"Feedback time series result exceeds the point limit"})
    );
    Ok(())
}

#[tokio::test]
async fn group_by_dimension_budget_fails_explicitly() -> TestResult<()> {
    let f = Fixture::start().await?;
    let router = f.router(true);
    let keys = json!([
        "traceId",
        "spanId",
        "entityType",
        "entityName",
        "entityVersionId",
        "parentEntityType",
        "parentEntityName",
        "parentEntityVersionId",
        "rootEntityType",
        "rootEntityName",
        "rootEntityVersionId",
        "userId",
        "organizationId",
        "resourceId",
        "runId",
        "sessionId",
        "threadId"
    ]);
    let body = json!({"feedbackType":"judge","interval":"1h","aggregation":"sum","groupBy":keys});
    let (status, result) = send(&router, Body::from(body.to_string()), None).await?;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{result}");
    assert_eq!(
        result,
        json!({"error":"Feedback time series groupBy dimension budget exceeded"})
    );
    Ok(())
}

#[tokio::test]
async fn oversized_dimension_value_fails_explicitly() -> TestResult<()> {
    let f = Fixture::start().await?;
    let router = f.router(true);
    let wide = "x".repeat(5000);
    f.event("wide", "2026-02-10T10:00:00Z", {
        let mut payload = fb(2.0);
        payload["entityName"] = json!(wide);
        payload
    })
    .await?;
    let body = json!({"feedbackType":"judge","interval":"1h","aggregation":"sum","groupBy":["entityName"]});
    let (status, result) = send(&router, Body::from(body.to_string()), None).await?;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{result}");
    assert_eq!(
        result,
        json!({"error":"Feedback time series dimension exceeds the maximum length"})
    );
    Ok(())
}

#[tokio::test]
async fn repeated_dimension_names_can_exceed_database_transfer_budget() -> TestResult<()> {
    let f = Fixture::start().await?;
    let router = f.router(true);
    sqlx::query(
        "INSERT INTO scarlett_observability_events (kind,id,timestamp,payload,project_id) \
         SELECT 'feedback', 'rep-'||g, '2026-02-10T10:00:00Z'::timestamptz + make_interval(mins => g), \
               jsonb_build_object('feedbackType','judge','value', g::float8, 'entityName', repeat('x', 4000)), \
               '00000000-0000-4000-8000-000000000001'::uuid \
        FROM generate_series(1, 3000) g",
    )
    .execute(&f.pool)
    .await?;
    let body = json!({"feedbackType":"judge","interval":"1m","aggregation":"sum","groupBy":["entityName"]});
    let (status, result) = send(&router, Body::from(body.to_string()), None).await?;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{result}");
    assert_eq!(
        result,
        json!({"error":"Feedback time series result exceeds the database transfer budget"})
    );
    Ok(())
}

#[tokio::test]
async fn moderate_repeated_dimensions_stay_under_response_budget() -> TestResult<()> {
    let f = Fixture::start().await?;
    let router = f.router(true);
    sqlx::query(
        "INSERT INTO scarlett_observability_events (kind,id,timestamp,payload,project_id) \
         SELECT 'feedback', 'mod-'||g, '2026-02-10T10:00:00Z'::timestamptz + make_interval(mins => g), \
               jsonb_build_object('feedbackType','judge','value', g::float8, 'entityName', repeat('x', 4000)), \
               '00000000-0000-4000-8000-000000000001'::uuid \
        FROM generate_series(1, 100) g",
    )
    .execute(&f.pool)
    .await?;
    let body = json!({"feedbackType":"judge","interval":"1m","aggregation":"sum","groupBy":["entityName"]});
    let result = timeseries(&router, body).await?;
    let wide = "x".repeat(4000);
    assert_eq!(result["series"].as_array().map(|s| s.len()), Some(1));
    assert_eq!(result["series"][0]["name"], json!(wide));
    assert_eq!(
        result["series"][0]["points"].as_array().map(|p| p.len()),
        Some(100)
    );
    Ok(())
}
