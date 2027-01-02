//! Mounted behavior from the pinned server aggregate schemas and PostgreSQL
//! feedback writer, including which validation failures skip the refinement.

use super::aggregate::router_for;
use super::*;

const METRICS: &str = "/api/observability/metrics/aggregate";
const FEEDBACK: &str = "/api/observability/feedback/aggregate";
const CURRENT: &str = "2026-02-10T12:00:00Z";
type TestResult<T> = Result<T, Box<dyn Error>>;

const ENTITY_TYPE_ISSUE: &str = "Invalid option: expected one of \"agent\"|\"scorer\"|\"rag_ingestion\"|\"trajectory\"|\"input_processor\"|\"input_step_processor\"|\"output_processor\"|\"output_step_processor\"|\"tool_result_processor\"|\"workflow_step\"|\"tool\"|\"mcp_server\"|\"workflow_run\"|\"memory\"|\"classifier\"";
const DISTINCT_COLUMN_REFINE_ISSUE: &str =
    "distinctColumn is required when aggregation is 'count_distinct'";
const AGGREGATION_ISSUE: &str = "Invalid option: expected one of \"sum\"|\"avg\"|\"min\"|\"max\"|\"count\"|\"count_distinct\"|\"last\"";

async fn post(router: &Router, path: &str, body: Value, status: StatusCode) -> TestResult<Value> {
    response_json(send(router, path, body.to_string()).await?, status).await
}

async fn send(router: &Router, path: &str, body: String) -> TestResult<Response> {
    let request = Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method(Method::POST)
        .uri(path)
        .header(header::HOST, "localhost")
        .header("x-scarlett-project", "00000000-0000-4000-8000-000000000001")
        .header(header::ORIGIN, "http://localhost")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(body))?;
    Ok(timeout(REQUEST_LIMIT, router.clone().oneshot(request)).await??)
}

#[tokio::test]
async fn metric_aggregate_refine_skips_blocking_filter_issues() -> TestResult<()> {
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
    assert_eq!(
        result,
        json!({"error":"Invalid request body","issues":[
            {"field":"filters.entityType","message":ENTITY_TYPE_ISSUE},
        ]})
    );
    let result = post(
        &router,
        METRICS,
        json!({"name":["latency"],"aggregation":"count_distinct","filters":{"traceIds":vec!["trace-1"; 1001]}}),
        StatusCode::BAD_REQUEST,
    )
    .await?;
    assert_eq!(
        result,
        json!({"error":"Invalid request body","issues":[
            {"field":"filters.traceIds","message":"Too big: expected array to have <=1000 items"},
        ]})
    );
    Ok(())
}

#[tokio::test]
async fn metric_aggregate_refine_pairs_with_the_name_too_small_issue_in_pinned_order()
-> TestResult<()> {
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
async fn numeric_aggregates_report_enum_options_for_a_missing_aggregation() -> TestResult<()> {
    // Given pinned schemas where aggregation is a required enum field on both signals.
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    for (path, body) in [
        (METRICS, json!({"name":["latency"],"filters":{}})),
        (FEEDBACK, json!({"feedbackType":"rating"})),
    ] {
        let result = post(&router, path, body, StatusCode::BAD_REQUEST).await?;
        assert_eq!(
            result,
            json!({"error":"Invalid request body","issues":[
                {"field":"aggregation","message":AGGREGATION_ISSUE},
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
        (
            json!({}),
            json!({"value":14,"estimatedCost":null,"costUnit":null}),
        ),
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
