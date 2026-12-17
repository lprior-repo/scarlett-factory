//! Mounted parity pins for the numeric aggregate validation contract the landed
//! fixtures miss: the pinned unconditional zod refine for `count_distinct`
//! without `distinctColumn` firing beside unrelated issues, zod's `Required`
//! message for a missing required `aggregation`, the `experimentIds` ANY push
//! as the only baseline-discriminating metric filter, and the pinned storage
//! default that counts status-less feedback rows under `needs-review`.
//!
//! Pinned oracle: mastra-core storage-Cc50aQAp.js (requireDistinctColumnRefinement
//! ~L864-869, metricsFilterSchema experimentIds L796, reviewStatus default comment
//! L571, feedbackReviewStatusSchema L538). Mounted implementation:
//! factory-observability-numeric-aggregate.rs validate()/enum_field()/string_array().

use super::*;

const METRICS: &str = "/api/observability/metrics/aggregate";
const FEEDBACK: &str = "/api/observability/feedback/aggregate";
const CURRENT: &str = "2026-02-10T12:00:00Z";
type TestResult<T> = Result<T, Box<dyn Error>>;

const ENTITY_TYPE_ISSUE: &str = "Invalid option: expected one of \"agent\"|\"scorer\"|\"rag_ingestion\"|\"trajectory\"|\"input_processor\"|\"input_step_processor\"|\"output_processor\"|\"output_step_processor\"|\"tool_result_processor\"|\"workflow_step\"|\"tool\"|\"mcp_server\"|\"workflow_run\"|\"memory\"|\"classifier\"";
const DISTINCT_COLUMN_REFINE_ISSUE: &str =
    "distinctColumn is required when aggregation is 'count_distinct'";

async fn post(router: &Router, path: &str, body: Value, status: StatusCode) -> TestResult<Value> {
    response_json(send(router, path, body.to_string()).await?, status).await
}

async fn send(router: &Router, path: &str, body: String) -> TestResult<Response> {
    let request = Request::builder()
        .method(Method::POST)
        .uri(path)
        .header(header::HOST, "localhost")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(body))?;
    Ok(timeout(REQUEST_LIMIT, router.clone().oneshot(request)).await??)
}

#[tokio::test]
async fn metric_aggregate_refine_fires_beside_an_unrelated_filter_issue() -> TestResult<()> {
    // Given the pinned getMetricAggregateArgsSchema chains requireDistinctColumnRefinement
    // unconditionally (storage-Cc50aQAp.js ~L864-869), zod reports the shape failure and
    // the refine failure together, shape issues first.
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    // When count_distinct runs without distinctColumn beside an unknown entityType filter.
    let result = post(
        &router,
        METRICS,
        json!({"name":["latency"],"aggregation":"count_distinct","filters":{"entityType":"nope"}}),
        StatusCode::BAD_REQUEST,
    )
    .await?;
    // Then the refine issue survives the unrelated enum issue. The mounted gate in
    // numeric-aggregate.rs only forwards the refine when every other issue is a
    // name-family Too small/Too big, so filters.entityType diverges from the pin.
    assert_eq!(
        result,
        json!({"error":"Invalid request body","issues":[
            {"field":"filters.entityType","message":ENTITY_TYPE_ISSUE},
            {"field":"distinctColumn","message":DISTINCT_COLUMN_REFINE_ISSUE},
        ]})
    );
    Ok(())
}

#[tokio::test]
async fn metric_aggregate_refine_pairs_with_the_name_too_small_issue_in_pinned_order() -> TestResult<()>
{
    // Given an empty name array fails the pinned nonempty shape check before the refine.
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    // When count_distinct runs without distinctColumn beside the empty name array.
    let result = post(
        &router,
        METRICS,
        json!({"name":[],"aggregation":"count_distinct"}),
        StatusCode::BAD_REQUEST,
    )
    .await?;
    // Then zod reports the shape issue before the refine issue, and the mounted gate
    // forwards both because the name issue is in the Too small family.
    assert_eq!(
        result,
        json!({"error":"Invalid request body","issues":[
            {"field":"name","message":"Too small: expected array to have >=1 items"},
            {"field":"distinctColumn","message":DISTINCT_COLUMN_REFINE_ISSUE},
        ]})
    );
    Ok(())
}

#[tokio::test]
async fn numeric_aggregates_report_required_for_a_missing_aggregation() -> TestResult<()> {
    // Given pinned schemas where aggregation is a required enum field on both signals.
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    // When the body omits aggregation entirely, zod reports its missing-field default.
    for (path, body) in [
        (METRICS, json!({"name":["latency"],"filters":{}})),
        (FEEDBACK, json!({"feedbackType":"rating"})),
    ] {
        let result = post(&router, path, body, StatusCode::BAD_REQUEST).await?;
        // Then the pin is zod's Required, not the enum option list the mounted
        // enum_field emits (numeric-aggregate.rs enum_field, AGGREGATIONS order).
        assert_eq!(
            result,
            json!({"error":"Invalid request body","issues":[
                {"field":"aggregation","message":"Required"},
            ]})
        );
    }
    Ok(())
}

#[tokio::test]
async fn metric_aggregate_experiment_ids_filter_is_the_baseline_discriminator() -> TestResult<()> {
    // Given three baseline-local metric rows whose only difference is experimentId.
    let fx = fixture().await?;
    for (id, experiment, value) in [
        ("alpha", Some("exp-alpha"), 2),
        ("beta", Some("exp-beta"), 7),
        ("none", None, 5),
    ] {
        let mut payload = json!({"name":"latency","value":value});
        if let Some(experiment) = experiment {
            payload["experimentId"] = json!(experiment);
        }
        insert_signal(&fx.pool, "metric", id, &payload, CURRENT).await?;
    }
    let router = router_for(&fx).await?;
    // When the pinned nonempty experimentIds array drives the payload ANY push, only
    // matching rows survive; the unfiltered sum proves the rows exist, and a missing
    // key sums nothing to null.
    for (filters, expected) in [
        (
            json!({"experimentIds":["exp-alpha"]}),
            json!({"value":2,"estimatedCost":null,"costUnit":null}),
        ),
        (
            json!({"experimentIds":["exp-alpha","exp-beta"]}),
            json!({"value":9,"estimatedCost":null,"costUnit":null}),
        ),
        (json!({}), json!({"value":14,"estimatedCost":null,"costUnit":null})),
        (
            json!({"experimentIds":["exp-missing"]}),
            json!({"value":null,"estimatedCost":null,"costUnit":null}),
        ),
    ] {
        let result = post(
            &router,
            METRICS,
            json!({"name":["latency"],"aggregation":"sum","filters":filters}),
            StatusCode::OK,
        )
        .await?;
        assert_eq!(result, expected, "{filters}");
    }
    // Then the pinned array contract holds on the mounted surface: nonempty, at most
    // 1000 items, string items.
    for (filters, issue) in [
        (
            json!({"experimentIds":[]}),
            json!({"field":"filters.experimentIds","message":"Too small: expected array to have >=1 items"}),
        ),
        (
            json!({"experimentIds":vec!["exp-alpha"; 1001]}),
            json!({"field":"filters.experimentIds","message":"Too big: expected array to have <=1000 items"}),
        ),
        (
            json!({"experimentIds":[7]}),
            json!({"field":"filters.experimentIds.0","message":"Invalid input: expected string, received number"}),
        ),
    ] {
        let result = post(
            &router,
            METRICS,
            json!({"name":["latency"],"aggregation":"sum","filters":filters}),
            StatusCode::BAD_REQUEST,
        )
        .await?;
        assert_eq!(
            result,
            json!({"error":"Invalid request body","issues":[issue]}),
            "{filters}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn feedback_aggregate_counts_statusless_rows_under_the_needs_review_default() -> TestResult<()>
{
    // Given one feedback row without reviewStatus and one explicitly reviewed row.
    let fx = fixture().await?;
    insert_signal(
        &fx.pool,
        "feedback",
        "statusless",
        &json!({"feedbackType":"rating","feedbackSource":"survey","value":3}),
        CURRENT,
    )
    .await?;
    insert_signal(
        &fx.pool,
        "feedback",
        "explicit-reviewed",
        &json!({"feedbackType":"rating","feedbackSource":"survey","reviewStatus":"reviewed","value":100}),
        CURRENT,
    )
    .await?;
    let router = router_for(&fx).await?;
    // When the needs-review filter runs, the pinned storage default (comment in
    // storage-Cc50aQAp.js L571: reviewStatus optional, defaults to needs-review)
    // pulls the statusless row in; the reviewed filter must exclude it.
    let needs_review = post(
        &router,
        FEEDBACK,
        json!({"feedbackType":"rating","aggregation":"count","filters":{"reviewStatus":"needs-review"}}),
        StatusCode::OK,
    )
    .await?;
    let reviewed = post(
        &router,
        FEEDBACK,
        json!({"feedbackType":"rating","aggregation":"count","filters":{"reviewStatus":"reviewed"}}),
        StatusCode::OK,
    )
    .await?;
    assert_eq!(needs_review, json!({"value":1}));
    assert_eq!(reviewed, json!({"value":1}));
    Ok(())
}