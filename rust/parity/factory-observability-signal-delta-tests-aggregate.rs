use super::*;

const METRICS: &str = "/api/observability/metrics/aggregate";
const FEEDBACK: &str = "/api/observability/feedback/aggregate";
const CURRENT: &str = "2026-02-10T12:00:00Z";
const PREVIOUS: &str = "2026-02-09T12:00:00Z";
type TestResult<T> = Result<T, Box<dyn Error>>;

async fn post(router: &Router, path: &str, body: Value, status: StatusCode) -> TestResult<Value> {
    let request = Request::builder()
        .method(Method::POST)
        .uri(path)
        .header(header::HOST, "localhost")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(body.to_string()))?;
    let response = timeout(REQUEST_LIMIT, router.clone().oneshot(request)).await??;
    response_json(response, status).await
}

fn window() -> Value {
    json!({"start":"2026-02-10T00:00:00Z","end":"2026-02-11T00:00:00Z","endExclusive":true})
}

async fn seed_metrics(pool: &PgPool) -> TestResult<()> {
    for (id, time, name, provider, value, cost, unit, region, org) in [
        (
            "one",
            CURRENT,
            "latency",
            "first",
            2.5,
            0.25,
            Some("USD"),
            "eu",
            None,
        ),
        (
            "two",
            CURRENT,
            "latency",
            "first",
            1.5,
            0.75,
            None,
            "eu",
            Some("local"),
        ),
        (
            "three",
            CURRENT,
            "tokens",
            "second",
            1.0,
            0.5,
            Some("tokens"),
            "eu",
            None,
        ),
        (
            "previous",
            PREVIOUS,
            "latency",
            "first",
            2.0,
            0.5,
            Some("USD"),
            "eu",
            None,
        ),
        (
            "peer",
            CURRENT,
            "latency",
            "intruder",
            100.,
            10.,
            Some("USD"),
            "eu",
            Some("peer"),
        ),
        (
            "label",
            CURRENT,
            "latency",
            "noise",
            100.,
            10.,
            Some("USD"),
            "us",
            None,
        ),
        (
            "endpoint",
            "2026-02-11T00:00:00Z",
            "latency",
            "later",
            100.,
            10.,
            Some("USD"),
            "eu",
            None,
        ),
    ] {
        let payload = json!({"name":name,"provider":provider,"value":value,"estimatedCost":cost,"costUnit":unit,"labels":{"region":region,"service":"jobs"},"organizationId":org});
        insert_signal(pool, "metric", id, &payload, time).await?;
    }
    Ok(())
}

#[tokio::test]
async fn metrics_aggregate_counts_distinct_dimensions_and_reports_comparison_costs()
-> TestResult<()> {
    // Given metrics with duplicate providers, mixed/null units, and a prior-day value.
    let fx = fixture().await?;
    seed_metrics(&fx.pool).await?;
    let router = router_for(&fx).await?;
    let filters = json!({"timestamp":window(),"labels":{"region":"eu"}});
    // When requesting a scoped count of providers, or a comparison of just latency.
    let distinct = post(&router, METRICS, json!({"name":["latency","tokens"],"aggregation":"count_distinct","distinctColumn":"provider","filters":filters}), StatusCode::OK).await?;
    let comparison = post(&router, METRICS, json!({"name":["latency","tokens"],"aggregation":"sum","filters":{"timestamp":window(),"labels":{"region":"eu"},"name":["latency"]},"comparePeriod":"previous_day"}), StatusCode::OK).await?;
    let empty = post(
        &router,
        METRICS,
        json!({"name":["latency"],"aggregation":"count","filters":{"organizationId":"peer"}}),
        StatusCode::OK,
    )
    .await?;
    // Then mixed units clear the unit, non-null unanimous units survive, and peer rows never count.
    assert_eq!(
        distinct,
        json!({"value":2,"estimatedCost":1.5,"costUnit":null})
    );
    assert_eq!(
        comparison,
        json!({"value":4,"estimatedCost":1,"costUnit":"USD","previousValue":2,"previousEstimatedCost":0.5,"changePercent":100,"costChangePercent":100})
    );
    assert_eq!(
        empty,
        json!({"value":0,"estimatedCost":null,"costUnit":null})
    );
    Ok(())
}

async fn seed_feedback(pool: &PgPool) -> TestResult<()> {
    for (id, time, value, source, actor, status, user) in [
        (
            "one",
            CURRENT,
            json!(2.5),
            "survey",
            "reviewer",
            "reviewed",
            None,
        ),
        (
            "two",
            CURRENT,
            json!(1.5),
            "survey",
            "reviewer",
            "reviewed",
            Some("local"),
        ),
        (
            "text",
            CURRENT,
            json!("100"),
            "survey",
            "reviewer",
            "reviewed",
            None,
        ),
        (
            "previous",
            PREVIOUS,
            json!(-2),
            "survey",
            "reviewer",
            "reviewed",
            None,
        ),
        (
            "peer",
            CURRENT,
            json!(100),
            "survey",
            "reviewer",
            "reviewed",
            Some("peer"),
        ),
        (
            "source",
            CURRENT,
            json!(100),
            "chat",
            "reviewer",
            "reviewed",
            None,
        ),
        (
            "actor",
            CURRENT,
            json!(100),
            "survey",
            "other",
            "reviewed",
            None,
        ),
        (
            "status",
            CURRENT,
            json!(100),
            "survey",
            "reviewer",
            "needs-review",
            None,
        ),
    ] {
        let payload = json!({"feedbackType":"rating","feedbackSource":source,"executionSource":"ui","feedbackUserId":actor,"reviewStatus":status,"value":value,"userId":user});
        insert_signal(pool, "feedback", id, &payload, time).await?;
    }
    Ok(())
}

#[tokio::test]
async fn feedback_aggregate_only_counts_numeric_records_with_matching_identity_and_actor()
-> TestResult<()> {
    // Given matching numeric feedback and unrelated textual, peer, status, and actor records.
    let fx = fixture().await?;
    seed_feedback(&fx.pool).await?;
    let router = router_for(&fx).await?;
    let filters = json!({"timestamp":window(),"feedbackType":["rating","other"],"reviewStatus":"reviewed","feedbackUserId":"reviewer","source":"survey","executionSource":"ui"});
    // When aggregating exact feedback, including the historical distinct-count alias.
    let comparison = post(&router, FEEDBACK, json!({"feedbackType":"rating","feedbackSource":"survey","aggregation":"count_distinct","comparePeriod":"previous_day","filters":filters}), StatusCode::OK).await?;
    let count = post(&router, FEEDBACK, json!({"feedbackType":"rating","feedbackSource":"survey","aggregation":"count","filters":filters}), StatusCode::OK).await?;
    let mismatch = post(&router, FEEDBACK, json!({"feedbackType":"rating","feedbackSource":"chat","aggregation":"avg","filters":filters}), StatusCode::OK).await?;
    // Then the alias sums, the count excludes numeric-looking text, and identity is ANDed.
    assert_eq!(
        comparison,
        json!({"value":4,"previousValue":-2,"changePercent":300})
    );
    assert_eq!(count, json!({"value":2}));
    assert_eq!(mismatch, json!({"value":null}));
    Ok(())
}

#[tokio::test]
async fn signal_aggregate_validation_reports_original_field_and_message() -> TestResult<()> {
    // Given a live router that must reject malformed contracts before reading storage.
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    for (path, request, field, message) in [
        (
            METRICS,
            json!({"name":[],"aggregation":"sum"}),
            "name",
            "Too small: expected array to have >=1 items",
        ),
        (
            METRICS,
            json!({"name":["latency"],"aggregation":"count_distinct"}),
            "distinctColumn",
            "distinctColumn is required when aggregation is 'count_distinct'",
        ),
        (
            METRICS,
            json!({"name":["latency"],"aggregation":"sum","filters":{"labels":{"region":12}}}),
            "filters.labels.region",
            "Invalid input: expected string, received number",
        ),
        (
            FEEDBACK,
            json!({"feedbackType":"rating","aggregation":"avg","filters":{"reviewStatus":"draft"}}),
            "filters.reviewStatus",
            "Invalid option: expected one of \"needs-review\"|\"reviewed\"",
        ),
    ] {
        // When validation rejects an invalid field, the reason survives projection.
        let result = post(&router, path, request, StatusCode::BAD_REQUEST).await?;
        assert_eq!(
            result,
            json!({"error":"Invalid request body","issues":[{"field":field,"message":message}]})
        );
    }
    Ok(())
}
