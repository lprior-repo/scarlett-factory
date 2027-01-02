use super::*;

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
        (json!({"raw":"ok"}), 0),
        (json!({"\u{85}raw":"ok"}), 1),
        (json!({"numeric":"3"}), 0),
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
    crate::units::observability_store::record_review_for(
        &fx.pool,
        crate::units::observability_store::FIXTURE_PROJECT,
        "local",
        "local",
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
    assert_eq!(
        result,
        json!({"error":"JSON keys collide after PostgreSQL normalization: verdict"})
    );
    Ok(())
}

#[tokio::test]
async fn feedback_aggregate_applies_precise_bounds_to_current_and_previous_windows()
-> TestResult<()> {
    let fx = fixture().await?;
    for (id, timestamp, value) in [
        ("prior", "2026-02-09T12:00:00.123456Z", 4),
        ("selected", "2026-02-10T12:00:00.123999Z", 6),
        ("later", "2026-02-10T12:00:00.124000Z", 100),
    ] {
        insert_signal(
            &fx.pool,
            "feedback",
            id,
            &json!({"feedbackType":"rating","value":value}),
            timestamp,
        )
        .await?;
    }
    let router = router_for(&fx).await?;
    let result = post(&router, FEEDBACK, json!({"feedbackType":"rating","aggregation":"sum","comparePeriod":"previous_day","filters":{"timestamp":{"end":"2026-02-10T12:00:00.123Z","start":"2026-02-10T12:00:00.123Z"}}}), StatusCode::OK).await?;
    assert_eq!(
        result,
        json!({"value":6,"previousValue":4,"changePercent":50})
    );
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
async fn metric_aggregate_preserves_bind_errors_and_the_final_millisecond_of_year_9999()
-> TestResult<()> {
    let fx = fixture().await?;
    insert_signal(
        &fx.pool,
        "metric",
        "edge",
        &json!({"name":"edge","value":7}),
        "9999-12-31T23:59:59.999999Z",
    )
    .await?;
    let router = router_for(&fx).await?;
    let payload = |timestamp, period| json!({"name":["edge"],"aggregation":"sum","comparePeriod":period,"filters":{"timestamp":timestamp}});
    let last = post(
        &router,
        METRICS,
        payload(
            json!({"start":"9999-12-31T23:59:59.999Z","end":"9999-12-31T23:59:59.999Z"}),
            "previous_day",
        ),
        StatusCode::OK,
    )
    .await?;
    assert_eq!(
        last,
        json!({"value":7,"estimatedCost":null,"costUnit":null,"previousValue":null,"previousEstimatedCost":null,"changePercent":null,"costChangePercent":null})
    );

    for (timestamp, period, expected) in [
        (
            json!({"start":"-000015-01-01T00:00:00.000Z","end":"+010000-01-01T00:00:00.000Z"}),
            "previous_day",
            "invalid input syntax for type timestamp with time zone: \"-000015-01-01T00:00:00.000Z\"",
        ),
        (
            json!({"start":"-000016-01-01T00:00:00.000Z"}),
            "previous_day",
            "time zone displacement out of range: \"-000016-01-01T00:00:00.000Z\"",
        ),
        (
            json!({"start":"0001-01-01T00:00:00.000Z","end":"0001-01-02T00:00:00.000Z"}),
            "previous_day",
            "date/time field value out of range: \"0000-12-31T00:00:00.000Z\"",
        ),
    ] {
        let result = post(
            &router,
            METRICS,
            payload(timestamp, period),
            StatusCode::INTERNAL_SERVER_ERROR,
        )
        .await?;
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
