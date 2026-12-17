use super::*;

const METRICS: &str = "/api/observability/metrics/aggregate";
const FEEDBACK: &str = "/api/observability/feedback/aggregate";
const CURRENT: &str = "2026-02-10T12:00:00Z";
const PREVIOUS: &str = "2026-02-09T12:00:00Z";
type TestResult<T> = Result<T, Box<dyn Error>>;

async fn post(router: &Router, path: &str, body: Value, status: StatusCode) -> TestResult<Value> {
    submit(router, path, "application/json", body.to_string(), status).await
}

async fn submit(
    router: &Router,
    path: &str,
    content_type: &str,
    body: String,
    status: StatusCode,
) -> TestResult<Value> {
    response_json(send(router, path, content_type, body).await?, status).await
}

async fn send(
    router: &Router,
    path: &str,
    content_type: &str,
    body: String,
) -> TestResult<Response> {
    let request = Request::builder()
        .method(Method::POST)
        .uri(path)
        .header(header::HOST, "localhost")
        .header(header::CONTENT_TYPE, content_type)
        .body(Body::from(body))?;
    Ok(timeout(REQUEST_LIMIT, router.clone().oneshot(request)).await??)
}

#[tokio::test]
async fn numeric_aggregates_project_sparse_records_and_emit_javascript_numbers() -> TestResult<()> {
    let fx = fixture().await?;
    insert_signal(&fx.pool, "metric", "first", &json!({"name":"latency","value":1_000_000_000_000_000_128_u64,"estimatedCost":5,"costUnit":"USD"}), PREVIOUS).await?;
    insert_signal(
        &fx.pool,
        "metric",
        "legacy",
        &json!({"name":"latency","estimatedCost":8,"costUnit":"EUR"}),
        CURRENT,
    )
    .await?;
    insert_signal(
        &fx.pool,
        "feedback",
        "unreviewed",
        &json!({"feedbackType":"rating","value":4}),
        CURRENT,
    )
    .await?;
    let router = router_for(&fx).await?;
    let input = json!({"name":["latency"],"aggregation":"last","filters":{"labels":{}}});
    let response = send(&router, METRICS, "application/json", input.to_string()).await?;
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = to_bytes(response.into_body(), 512).await?;
    let body = std::str::from_utf8(&bytes)?;
    assert_eq!(
        body,
        r#"{"value":1000000000000000100,"estimatedCost":13,"costUnit":null}"#
    );
    let feedback = post(&router, FEEDBACK, json!({"feedbackType":"rating","feedbackSource":"","aggregation":"sum","filters":{"reviewStatus":"needs-review"}}), StatusCode::OK).await?;
    assert_eq!(feedback, json!({"value":4}));
    Ok(())
}

#[tokio::test]
async fn metric_aggregate_sheds_a_third_request_and_recovers_after_cancellation() -> TestResult<()>
{
    let fx = fixture().await?;
    let pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(2)
        .connect(&fx.url)
        .await?;
    let router = router_with_pool(&fx, pool.clone());
    let mut blocker = fx.pool.begin().await?;
    let blocker_pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut *blocker)
        .await?;
    sqlx::query("LOCK TABLE scarlett_observability_events IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *blocker)
        .await?;
    let payload = json!({"name":["latency"],"aggregation":"count"});
    let blocked_pids = {
        let mut first = std::pin::pin!(post(&router, METRICS, payload.clone(), StatusCode::OK));
        let mut second = std::pin::pin!(post(&router, METRICS, payload.clone(), StatusCode::OK));
        let pids = tokio::select! {
            result = &mut first => return Err(format!("first request finished before lock observation: {result:?}").into()),
            result = &mut second => return Err(format!("second request finished before lock observation: {result:?}").into()),
            blocked = wait_for_two_waiters(&fx.pool, blocker_pid) => blocked?,
        };
        let third = post(
            &router,
            METRICS,
            payload.clone(),
            StatusCode::SERVICE_UNAVAILABLE,
        )
        .await?;
        assert_eq!(third, json!({"error":"Metric aggregate is busy"}));
        pids
    };
    blocker.rollback().await?;
    let mut recovered = pool.acquire().await?;
    let pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut *recovered)
        .await?;
    assert!(
        !blocked_pids.contains(&pid),
        "a canceled backend rejoined the pool"
    );
    sqlx::query("CREATE TABLE aggregate_cancellation_probe (value integer)")
        .execute(&mut *recovered)
        .await?;
    let committed: bool =
        sqlx::query_scalar("SELECT to_regclass('aggregate_cancellation_probe') IS NOT NULL")
            .fetch_one(&fx.pool)
            .await?;
    assert!(
        committed,
        "the recovered connection was left inside a transaction"
    );
    drop(recovered);
    let result = post(&router, METRICS, payload, StatusCode::OK).await?;
    assert_eq!(
        result,
        json!({"value":0,"estimatedCost":null,"costUnit":null})
    );
    Ok(())
}

async fn wait_for_two_waiters(pool: &PgPool, blocker_pid: i32) -> TestResult<Vec<i32>> {
    for _ in 0..100 {
        let waiters: Vec<i32> = sqlx::query_scalar(
            "SELECT pid FROM pg_stat_activity WHERE $1 = ANY(pg_blocking_pids(pid))",
        )
        .bind(blocker_pid)
        .fetch_all(pool)
        .await?;
        if waiters.len() == 2 {
            return Ok(waiters);
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    Err("did not observe two requests blocked by the fixture lock".into())
}
#[tokio::test]
async fn metric_aggregate_counts_only_matching_production_review_verdicts() -> TestResult<()> {
    // Given two distinct outcomes emitted through the actual verification telemetry writer.
    let fx = fixture().await?;
    let now = chrono::Utc::now();
    crate::units::observability_store::record_review(&fx.pool, now, &json!({"approved":true}))
        .await?;
    crate::units::observability_store::record_review(&fx.pool, now, &json!({"approved":false}))
        .await?;
    let router = router_for(&fx).await?;

    // When the metric aggregate selects only the approved label and the stored execution context.
    let result = post(&router, METRICS, json!({"name":["verification.duration_ms"],"aggregation":"count","filters":{"labels":{"verdict":"approved"},"environment":"local","serviceName":"scarlett"}}), StatusCode::OK).await?;

    // Then exactly one real metric is counted. The writer does not invent billing data.
    assert_eq!(
        result,
        json!({"value":1,"estimatedCost":null,"costUnit":null})
    );
    Ok(())
}

#[tokio::test]
async fn metric_timestamp_bounds_match_a_listed_timestamp_at_millisecond_precision()
-> TestResult<()> {
    // Given three samples around a pre-epoch millisecond boundary.
    let fx = fixture().await?;
    for (id, timestamp, value) in [
        ("prior", "1969-12-31T23:59:59.998999Z", 4),
        ("selected", "1969-12-31T23:59:59.999123Z", 2),
        ("next", "1970-01-01T00:00:00.000000Z", 8),
    ] {
        insert_signal(
            &fx.pool,
            "metric",
            id,
            &json!({"metricId":id,"name":"boundary","value":value,"timestamp":timestamp}),
            timestamp,
        )
        .await?;
    }
    let router = router_for(&fx).await?;
    let (status, list) = get_json(&router, "/api/observability/metrics").await?;
    assert_eq!(status, StatusCode::OK);
    let boundary = list["metrics"]
        .as_array()
        .ok_or("missing metric list")?
        .iter()
        .find(|row| row["metricId"] == "selected")
        .and_then(|row| row["timestamp"].as_str())
        .ok_or("selected metric has no timestamp")?;

    // When a client reuses that displayed timestamp, inclusive bounds include the
    // whole selected millisecond, and exclusive bounds exclude it on either side.
    for (window, expected) in [
        (json!({"start":boundary,"end":boundary}), 2),
        (json!({"start":boundary,"startExclusive":true}), 8),
        (json!({"end":boundary,"endExclusive":true}), 4),
    ] {
        let result = post(
            &router,
            METRICS,
            json!({"name":["boundary"],"aggregation":"sum","filters":{"timestamp":window}}),
            StatusCode::OK,
        )
        .await?;
        assert_eq!(
            result,
            json!({"value":expected,"estimatedCost":null,"costUnit":null}),
            "{window}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn metric_distinct_execution_source_uses_the_same_projection_as_equality() -> TestResult<()> {
    let fx = fixture().await?;
    for (id, row) in [
        (
            "legacy",
            json!({"name":"reviews","value":2,"source":"review"}),
        ),
        (
            "override",
            json!({"name":"reviews","value":7,"source":"review","executionSource":"manual"}),
        ),
    ] {
        insert_signal(&fx.pool, "metric", id, &row, CURRENT).await?;
    }
    let router = router_for(&fx).await?;
    for (filters, expected) in [(json!({"executionSource":"review"}), 1), (json!({}), 2)] {
        let result = post(&router, METRICS, json!({"name":["reviews"],"aggregation":"count_distinct","distinctColumn":"executionSource","filters":filters}), StatusCode::OK).await?;
        assert_eq!(
            result,
            json!({"value":expected,"estimatedCost":null,"costUnit":null}),
            "{filters}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn metric_labels_match_storage_normalization_without_trimming_filters() -> TestResult<()> {
    let fx = fixture().await?;
    let row = json!({"name":"legacy","value":2,"labels":{"﻿ verdict ":" approved ","blank":" ","numeric":3,"raw":"ok"}});
    insert_signal(&fx.pool, "metric", "legacy", &row, CURRENT).await?;
    let router = router_for(&fx).await?;
    for (labels, expected) in [
        (json!({"verdict":"approved"}), 1),
        (json!({"verdict":" approved "}), 0),
        (json!({"blank":" "}), 0),
        (json!({"raw":"ok"}), 1),
        (json!({"raw":"ok"}), 0),
    ] {
        let result = post(
            &router,
            METRICS,
            json!({"name":["legacy"],"aggregation":"count","filters":{"labels":labels}}),
            StatusCode::OK,
        )
        .await?;
        assert_eq!(
            result,
            json!({"value":expected,"estimatedCost":null,"costUnit":null}),
            "{labels}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn metric_label_filter_uses_pg_json_string_conversion() -> TestResult<()> {
    let fx = fixture().await?;
    crate::units::observability_store::record_review(
        &fx.pool,
        chrono::Utc::now(),
        &json!({"approved":true}),
    )
    .await?;
    let router = router_for(&fx).await?;
    let result = post(&router, METRICS, json!({"name":["verification.duration_ms"],"aggregation":"count","filters":{"labels":{"ver\u{0}dict":"appro\u{0}ved"}}}), StatusCode::OK).await?;
    assert_eq!(
        result,
        json!({"value":1,"estimatedCost":null,"costUnit":null})
    );
    Ok(())
}


#[tokio::test]
async fn metric_label_filter_rejects_keys_that_collide_after_pg_normalization() -> TestResult<()> {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let input = json!({"name":["none"],"aggregation":"count","filters":{"labels":{"verdict":"approved","ver\u{0}dict":"rejected"}}});
    let result = post(&router, METRICS, input, StatusCode::INTERNAL_SERVER_ERROR).await?;
    assert_eq!(result, json!({"error":"JSON keys collide after PostgreSQL normalization: verdict"}));
    Ok(())
}

#[tokio::test]
async fn feedback_aggregate_applies_precise_bounds_to_current_and_previous_windows() -> TestResult<()> {
    let fx = fixture().await?;
    for (id, timestamp, value) in [
        ("prior", "2026-02-09T12:00:00.123456Z", 4),
        ("selected", "2026-02-10T12:00:00.123999Z", 6),
        ("later", "2026-02-10T12:00:00.124000Z", 100),
    ] {
        insert_signal(&fx.pool, "feedback", id, &json!({"feedbackType":"rating","value":value}), timestamp).await?;
    }
    let router = router_for(&fx).await?;
    let result = post(&router, FEEDBACK, json!({"feedbackType":"rating","aggregation":"sum","comparePeriod":"previous_day","filters":{"timestamp":{"end":"2026-02-10T12:00:00.123Z","start":"2026-02-10T12:00:00.123Z"}}}), StatusCode::OK).await?;
    assert_eq!(result, json!({"value":6,"previousValue":4,"changePercent":50}));
    Ok(())
}

#[tokio::test]
async fn numeric_aggregate_reports_unbindable_bounds_even_on_empty_relations() -> TestResult<()> {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let timestamp = json!({"end":"+010000-01-01T00:00:00.000Z"});
    for (path, input) in [
        (
            METRICS,
            json!({"name":["missing"],"aggregation":"count","filters":{"timestamp":timestamp}}),
        ),
        (
            FEEDBACK,
            json!({"feedbackType":"missing","aggregation":"count","filters":{"timestamp":timestamp}}),
        ),
    ] {
        let result = post(&router, path, input, StatusCode::INTERNAL_SERVER_ERROR).await?;
        assert_eq!(
            result,
            json!({"error":"time zone displacement out of range: \"+010000-01-01T00:00:00.000Z\""})
        );
    }
    Ok(())
}


#[tokio::test]
async fn metric_aggregate_preserves_bind_errors_and_the_final_millisecond_of_year_9999() -> TestResult<()> {
    let fx = fixture().await?;
    insert_signal(&fx.pool, "metric", "edge", &json!({"name":"edge","value":7}), "9999-12-31T23:59:59.999999Z").await?;
    let router = router_for(&fx).await?;
    let payload = |timestamp, period| json!({"name":["edge"],"aggregation":"sum","comparePeriod":period,"filters":{"timestamp":timestamp}});
    let last = post(&router, METRICS, payload(json!({"start":"9999-12-31T23:59:59.999Z","end":"9999-12-31T23:59:59.999Z"}), "previous_day"), StatusCode::OK).await?;
    assert_eq!(last, json!({"value":7,"estimatedCost":null,"costUnit":null,"previousValue":null,"previousEstimatedCost":null,"changePercent":null,"costChangePercent":null}));

    for (timestamp, period, expected) in [
        (json!({"start":"-000015-01-01T00:00:00.000Z","end":"+010000-01-01T00:00:00.000Z"}), "previous_day", "invalid input syntax for type timestamp with time zone: \"-000015-01-01T00:00:00.000Z\""),
        (json!({"start":"-000016-01-01T00:00:00.000Z"}), "previous_day", "time zone displacement out of range: \"-000016-01-01T00:00:00.000Z\""),
        (json!({"start":"0001-01-01T00:00:00.000Z","end":"0001-01-02T00:00:00.000Z"}), "previous_day", "date/time field value out of range: \"0000-12-31T00:00:00.000Z\""),
    ] {
        let result = post(&router, METRICS, payload(timestamp, period), StatusCode::INTERNAL_SERVER_ERROR).await?;
        assert_eq!(result, json!({"error":expected}));
    }
    Ok(())
}

#[tokio::test]
async fn numeric_aggregate_distinguishes_primitive_conversion_errors_from_invalid_dates()
-> TestResult<()> {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    for (start, received) in [
        (json!({"toString":"x"}), "object"),
        (json!([2026, [{"toString":null}]]), "array"),
        (json!([{"nested":{"toString":"x"}}]), "Date"),
    ] {
        for (path, input) in [
            (
                METRICS,
                json!({"name":["missing"],"aggregation":"count","filters":{"timestamp":{"start":start}}}),
            ),
            (
                FEEDBACK,
                json!({"feedbackType":"missing","aggregation":"count","filters":{"timestamp":{"start":start}}}),
            ),
        ] {
            let result = post(&router, path, input, StatusCode::BAD_REQUEST).await?;
            assert_eq!(
                result,
                json!({"error":"Invalid request body","issues":[{"field":"filters.timestamp.start","message":format!("Invalid input: expected date, received {received}")}]})
            );
        }
    }
    Ok(())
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
            "prior-peer",
            PREVIOUS,
            "latency",
            "intruder",
            100.,
            10.,
            Some("USD"),
            "eu",
            Some("peer"),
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
    insert_signal(&fx.pool, "feedback", "deprecated-source", &json!({"feedbackType":"rating","feedbackSource":"survey","executionSource":"survey","feedbackUserId":"reviewer","reviewStatus":"reviewed","value":500}), CURRENT).await?;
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
async fn feedback_legacy_source_falls_back_for_both_filters_and_explicit_fields_take_precedence()
-> TestResult<()> {
    let fx = fixture().await?;
    for (id, source, execution, value) in [
        ("separate", "survey", "ui", 2),
        ("matches-both", "survey", "survey", 3),
        ("wrong-identity", "chat", "survey", 11),
    ] {
        insert_signal(&fx.pool, "feedback", id, &json!({"feedbackType":"rating","feedbackSource":source,"executionSource":execution,"value":value}), CURRENT).await?;
    }
    let router = router_for(&fx).await?;
    let by_alias = post(
        &router,
        FEEDBACK,
        json!({"feedbackType":"rating","aggregation":"sum","filters":{"source":"survey"}}),
        StatusCode::OK,
    )
    .await?;
    let by_preferred = post(&router, FEEDBACK, json!({"feedbackType":"rating","aggregation":"sum","filters":{"source":"chat","feedbackSource":"survey","executionSource":"ui"}}), StatusCode::OK).await?;
    assert_eq!(by_alias, json!({"value":3}));
    assert_eq!(by_preferred, json!({"value":2}));
    Ok(())
}

#[tokio::test]
async fn metric_aggregate_accepts_multipart_and_does_not_parse_plain_text_as_json() -> TestResult<()>
{
    let fx = fixture().await?;
    insert_signal(
        &fx.pool,
        "metric",
        "one",
        &json!({"name":"latency","value":2}),
        CURRENT,
    )
    .await?;
    let router = router_for(&fx).await?;
    let fields = concat!(
        "--test\r\nContent-Disposition: form-data; name=\"name\"\r\n\r\n[\"latency\"]\r\n",
        "--test\r\nContent-Disposition: form-data; name=\"aggregation\"\r\n\r\nsum\r\n--test--\r\n"
    );
    let multipart = submit(
        &router,
        METRICS,
        "multipart/form-data; boundary=test",
        fields.to_owned(),
        StatusCode::OK,
    )
    .await?;
    assert_eq!(
        multipart,
        json!({"value":2,"estimatedCost":null,"costUnit":null})
    );
    let plain = submit(
        &router,
        METRICS,
        "text/plain",
        json!({"name":["latency"],"aggregation":"sum"}).to_string(),
        StatusCode::BAD_REQUEST,
    )
    .await?;
    assert_eq!(
        plain,
        json!({"error":"Invalid request body","issues":[{"field":"root","message":"Invalid input: expected object, received undefined"}]})
    );
    Ok(())
}

#[tokio::test]
async fn feedback_query_sources_bind_exact_driver_text_without_expanding_identity() -> TestResult<()>
{
    let fx = fixture().await?;
    for (id, source, value) in [
        ("survey", "survey", 3),
        ("chat", "human review", 5),
        ("array", r#"{"survey","human review"}"#, 7),
    ] {
        insert_signal(
            &fx.pool,
            "feedback",
            id,
            &json!({"feedbackType":"rating","feedbackSource":source,"value":value}),
            CURRENT,
        )
        .await?;
    }
    let router = router_for(&fx).await?;
    let path =
        "/api/observability/feedback/aggregate?feedbackSource=survey&feedbackSource=human+review";
    let result = post(
        &router,
        path,
        json!({"feedbackType":"rating","aggregation":"sum"}),
        StatusCode::OK,
    )
    .await?;
    assert_eq!(result, json!({"value":7}));
    let override_query = post(
        &router,
        path,
        json!({"feedbackType":"rating","feedbackSource":"survey","aggregation":"sum"}),
        StatusCode::OK,
    )
    .await?;
    assert_eq!(override_query, json!({"value":3}));
    Ok(())
}

#[tokio::test]
async fn metric_last_returns_latest_value_and_all_matching_costs() -> TestResult<()> {
    let fx = fixture().await?;
    insert_signal(
        &fx.pool,
        "metric",
        "old",
        &json!({"name":"latency","value":1,"estimatedCost":0.5,"costUnit":"USD"}),
        PREVIOUS,
    )
    .await?;
    insert_signal(
        &fx.pool,
        "metric",
        "new",
        &json!({"name":"latency","value":2.5,"estimatedCost":0.25,"costUnit":"USD"}),
        CURRENT,
    )
    .await?;
    let router = router_for(&fx).await?;
    let result = post(
        &router,
        METRICS,
        json!({"name":["latency"],"aggregation":"last"}),
        StatusCode::OK,
    )
    .await?;
    assert_eq!(
        result,
        json!({"value":2.5,"estimatedCost":0.75,"costUnit":"USD"})
    );
    Ok(())
}

#[tokio::test]
async fn metric_aggregate_distinguishes_epoch_bound_and_raw_comparison_fallback() -> TestResult<()>
{
    let fx = fixture().await?;
    seed_metrics(&fx.pool).await?;
    insert_signal(
        &fx.pool,
        "metric",
        "pre-epoch",
        &json!({"name":"latency","value":1}),
        "1969-12-31T23:59:59Z",
    )
    .await?;
    let router = router_for(&fx).await?;
    let path = "/api/observability/metrics/aggregate?comparePeriod=previous_day";
    let after_epoch = post(
        &router,
        path,
        json!({"name":["latency"],"aggregation":"count","filters":{"timestamp":{"end":null}}}),
        StatusCode::OK,
    )
    .await?;
    assert_eq!(
        after_epoch,
        json!({"value":1,"estimatedCost":null,"costUnit":null})
    );
    let from_query = post(&router, path, json!({"name":["latency"],"aggregation":"sum","filters":{"timestamp":window(),"labels":{"region":"eu"}}}), StatusCode::OK).await?;
    assert_eq!(
        from_query,
        json!({"value":4,"estimatedCost":1,"costUnit":"USD","previousValue":2,"previousEstimatedCost":0.5,"changePercent":100,"costChangePercent":100})
    );
    let body_wins = post(&router, path, json!({"name":["latency"],"aggregation":"sum","filters":{"timestamp":window(),"labels":{"region":"eu"}},"comparePeriod":"previous_week"}), StatusCode::OK).await?;
    assert_eq!(
        body_wins,
        json!({"value":4,"estimatedCost":1,"costUnit":"USD","previousValue":null,"previousEstimatedCost":null,"changePercent":null,"costChangePercent":null})
    );
    Ok(())
}

#[tokio::test]
async fn metric_aggregate_uses_legacy_dates_and_rejects_padded_iso_and_unbindable_years()
-> TestResult<()> {
    // Given stored data within February, but near neither coerced boundary.
    let fx = fixture().await?;
    insert_signal(
        &fx.pool,
        "metric",
        "feb-value",
        &json!({"name":"latency","value":4}),
        "2026-02-05T12:00:00Z",
    )
    .await?;
    insert_signal(
        &fx.pool,
        "metric",
        "jan-value",
        &json!({"name":"latency","value":50}),
        "2026-01-05T12:00:00Z",
    )
    .await?;
    let router = router_for(&fx).await?;
    let input = |start: Value, end: Value| json!({"name":["latency"],"aggregation":"sum","filters":{"timestamp":{"start":start,"end":end}}});

    // When callers use legacy strings or date-array coercion, only February is selected.
    let legacy = post(
        &router,
        METRICS,
        input(json!("February 2026"), json!([2, 10, 2026])),
        StatusCode::OK,
    )
    .await?;
    assert_eq!(
        legacy,
        json!({"value":4,"estimatedCost":null,"costUnit":null})
    );

    // Then padded ISO fails validation; extended ISO is valid Date input but PG rejects its bind.
    let padded = post(
        &router,
        METRICS,
        input(json!(" 2026-02-01T12:00Z "), json!("2026-02-10")),
        StatusCode::BAD_REQUEST,
    )
    .await?;
    assert_eq!(
        padded["issues"][0],
        json!({"field":"filters.timestamp.start","message":"Invalid input: expected date, received Date"})
    );
    let extended = post(
        &router,
        METRICS,
        input(json!("2026-02-01"), json!("+010000-01-01T00:00:00.000Z")),
        StatusCode::INTERNAL_SERVER_ERROR,
    )
    .await?;
    assert!(extended["error"].is_string());
    Ok(())
}

#[tokio::test]
async fn metric_aggregate_resolves_an_offsetless_clock_in_the_process_zone() -> TestResult<()> {
    use chrono::{Local, TimeDelta, TimeZone};

    // Given samples straddling noon in the process timezone (not necessarily UTC).
    let fx = fixture().await?;
    let noon = Local
        .with_ymd_and_hms(2026, 2, 7, 12, 0, 0)
        .single()
        .ok_or("fixture noon must be unambiguous")?;
    let before = (noon - TimeDelta::minutes(1)).to_rfc3339();
    insert_signal(
        &fx.pool,
        "metric",
        "before-noon",
        &json!({"name":"clock","value":64}),
        &before,
    )
    .await?;
    insert_signal(
        &fx.pool,
        "metric",
        "at-noon",
        &json!({"name":"clock","value":8}),
        &noon.to_rfc3339(),
    )
    .await?;
    let router = router_for(&fx).await?;

    // When the request specifies the same wall clock without an offset,
    // the value at noon survives; the one before noon does not.
    let got = post(&router, METRICS, json!({
        "name":["clock"], "aggregation":"sum", "filters":{"timestamp":{"start":"2026-02-07T12:00:00"}}
    }), StatusCode::OK).await?;
    assert_eq!(got, json!({"value":8,"estimatedCost":null,"costUnit":null}));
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
            "/api/observability/metrics/aggregate?distinctColumn=provider",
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
            METRICS,
            json!({"name":["latency"],"aggregation":"sum","filters":{"timestamp":{"start":"not-a-date"}}}),
            "filters.timestamp.start",
            "Invalid input: expected date, received Date",
        ),
        (
            FEEDBACK,
            json!({"feedbackType":"rating","aggregation":"avg","filters":{"reviewStatus":"draft"}}),
            "filters.reviewStatus",
            "Invalid option: expected one of \"needs-review\"|\"reviewed\"",
        ),
        (
            FEEDBACK,
            json!({"feedbackType":"rating","aggregation":"avg","filters":{"reviewStatus":7}}),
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
