use std::{error::Error, sync::Arc, time::Duration};

use axum::{
    Extension, Router,
    body::{Body, to_bytes},
    http::{Method, Request, StatusCode, header},
};
use replay_db_rs::{ReplayDb, ToolPaths};
use serde_json::{Value, json};
use sqlx::PgPool;
use tokio::{
    sync::{Notify, watch},
    time::timeout,
};
use tower::ServiceExt as _;

const METRIC_PATH: &str = "/api/observability/metrics/aggregate";
const FEEDBACK_PATH: &str = "/api/observability/feedback/aggregate";
const DOMAIN_UNAVAILABLE: &str = "Observability storage domain is not available";
const LIMIT: Duration = Duration::from_secs(8);
type TestResult<T> = Result<T, Box<dyn Error>>;

struct Fixture {
    db: ReplayDb,
    pool: PgPool,
}

impl Fixture {
    async fn start() -> TestResult<Self> {
        let db = ReplayDb::start(ToolPaths::from_path()?).await?;
        let pool = PgPool::connect(&db.url()).await?;
        crate::fresh_schema::ensure_public_schema(&mut *pool.acquire().await?).await?;
        crate::units::observability_store::install(&pool).await?;
        Ok(Self { db, pool })
    }

    fn router(&self, enable: bool) -> Router {
        let storage = crate::units::factory_mastra_api_agent_controller::test_support::storage_at(
            &self.db.url(),
        );
        let (_shutdown, shutdown) = watch::channel(false);
        let dispatch = crate::units::DispatchRuntime::new(storage.pool.clone(), shutdown);
        let router = crate::units::router(
            storage,
            Arc::default(),
            Arc::new(Notify::new()),
            crate::units::Original::Disabled,
            dispatch,
        );
        if enable {
            router.layer(Extension(
                crate::units::observability_store::LocalObservabilityForTest,
            ))
        } else {
            router
        }
    }

    async fn event(&self, kind: &str, id: &str, timestamp: &str, payload: Value) -> TestResult<()> {
        sqlx::query("INSERT INTO scarlett_observability_events (kind,id,timestamp,payload) VALUES ($1,$2,$3::text::timestamptz,$4)")
            .bind(kind).bind(id).bind(timestamp).bind(payload).execute(&self.pool).await?;
        Ok(())
    }
}

async fn send(router: &Router, path: &str, raw: Body, uri_suffix: &str) -> TestResult<(StatusCode, Value)> {
    let request = Request::builder()
        .method(Method::POST)
        .uri(format!("{path}{uri_suffix}"))
        .header(header::HOST, "localhost")
        .header(header::CONTENT_TYPE, "application/json")
        .body(raw)?;
    let response = timeout(LIMIT, router.clone().oneshot(request)).await??;
    let status = response.status();
    let bytes = timeout(LIMIT, to_bytes(response.into_body(), 64 * 1024)).await??;
    let value = serde_json::from_slice(&bytes)
        .map_err(|err| format!("{status}: {err}: {}", String::from_utf8_lossy(&bytes)))?;
    Ok((status, value))
}

async fn post(router: &Router, path: &str, body: Value) -> TestResult<Value> {
    let (status, result) = send(router, path, Body::from(body.to_string()), "").await?;
    assert_eq!(status, StatusCode::OK, "{body} -> {result}");
    Ok(result)
}

fn metric(value: f64) -> Value {
    json!({"name":"llm","value":value,"estimatedCost":0.5,"costUnit":"USD","executionSource":"offline","tags":["release"]})
}

fn feedback(value: f64, payload_extra: Value) -> Value {
    let base = json!({"feedbackType":"rating","value":value,"feedbackSource":"widget","executionSource":"offline"});
    let Value::Object(mut merged) = base else {
        return base;
    };
    if let Value::Object(extra) = payload_extra {
        for (key, value) in extra {
            merged.insert(key, value);
        }
    }
    Value::Object(merged)
}

async fn seed(f: &Fixture) -> TestResult<()> {
    f.event("metric", "m1", "2026-02-10T12:00:00Z", metric(10.0)).await?;
    f.event("metric", "m2", "2026-02-10T14:00:00Z", metric(20.0)).await?;
    f.event("metric", "m-non-numeric", "2026-02-10T13:00:00Z", json!({"name":"llm","value":"ten"})).await?;
    f.event("metric", "m-distinct-b", "2026-02-10T12:30:00Z", json!({"name":"other","value":5.0})).await?;
    f.event("metric", "m-previous-day", "2026-02-09T12:00:00Z", metric(1.0)).await?;
    f.event("metric", "m-duration", "2026-02-10T10:00:00Z", metric(3.0)).await?;
    f.event("metric", "m-outside-window", "2026-02-10T09:00:00Z", metric(100.0)).await?;
    f.event("feedback", "f1", "2026-02-10T12:00:00Z", feedback(4.0, json!({"reviewStatus":"needs-review"}))).await?;
    f.event("feedback", "f2", "2026-02-10T13:00:00Z", feedback(2.0, json!({"reviewStatus":"reviewed","feedbackSource":"api"}))).await?;
    f.event("feedback", "f-empty-type", "2026-02-10T13:30:00Z", feedback(6.0, json!({"feedbackType":""}))).await?;
    f.event("feedback", "f-previous-day", "2026-02-09T12:00:00Z", feedback(1.0, json!({"reviewStatus":"needs-review"}))).await?;
    f.event("log", "l1", "2026-02-10T12:00:00Z", json!({"value":99.0})).await?;
    Ok(())
}

#[tokio::test]
async fn metric_sum_gates_non_numeric_and_shaps_cost() -> TestResult<()> {
    let f = Fixture::start().await?;
    seed(&f).await?;
    let router = f.router(true);
    let result = post(&router, METRIC_PATH, json!({"name":["llm"],"aggregation":"sum","filters":{"timestamp":{"start":"2026-02-10T12:00:00Z","end":"2026-02-10T14:00:00Z"}}})).await?;
    assert_eq!(result["value"], json!(30));
    assert_eq!(result["estimatedCost"], json!(1));
    assert_eq!(result["costUnit"], json!("USD"));
    Ok(())
}

#[tokio::test]
async fn metric_cost_unit_empty_becomes_null() -> TestResult<()> {
    let f = Fixture::start().await?;
    f.event("metric", "m-empty-unit", "2026-02-10T12:00:00Z", json!({"name":"llm","value":1.0,"costUnit":""})).await?;
    let router = f.router(true);
    let result = post(&router, METRIC_PATH, json!({"name":["llm"],"aggregation":"sum"})).await?;
    assert_eq!(result["costUnit"], Value::Null);
    Ok(())
}

#[tokio::test]
async fn metric_count_distinct_refine_requires_body_column() -> TestResult<()> {
    let f = Fixture::start().await?;
    seed(&f).await?;
    let router = f.router(true);
    let (status, result) = send(&router, METRIC_PATH, Body::from(json!({"name":["llm"],"aggregation":"count_distinct"}).to_string()), "").await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(result["issues"][0]["field"], json!("distinctColumn"));
    assert_eq!(result["issues"][0]["message"], json!("count_distinct aggregation requires a 'distinctColumn' argument"));
    Ok(())
}

#[tokio::test]
async fn metric_count_distinct_rejects_unknown_column() -> TestResult<()> {
    let f = Fixture::start().await?;
    seed(&f).await?;
    let router = f.router(true);
    let (status, result) = send(&router, METRIC_PATH, Body::from(json!({"name":["llm"],"aggregation":"count_distinct","distinctColumn":"bogus"}).to_string()), "").await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(result["issues"][0]["message"].as_str().unwrap().starts_with("Invalid option: expected one of"));
    Ok(())
}

#[tokio::test]
async fn metric_count_distinct_query_fallback() -> TestResult<()> {
    let f = Fixture::start().await?;
    seed(&f).await?;
    let router = f.router(true);
    // distinctColumn absent from body; the query carries the raw value.
    let (status, result) = send(&router, METRIC_PATH, Body::from(json!({"name":["llm","other"],"aggregation":"count_distinct"}).to_string()), "?distinctColumn=name").await?;
    assert_eq!(status, StatusCode::OK, "{result}");
    assert_eq!(result["value"], json!(2));
    Ok(())
}

#[tokio::test]
async fn metric_compare_previous_day_from_query() -> TestResult<()> {
    let f = Fixture::start().await?;
    seed(&f).await?;
    let router = f.router(true);
    let (status, result) = send(&router, METRIC_PATH, Body::from(json!({"name":["llm"],"aggregation":"sum","filters":{"timestamp":{"start":"2026-02-10T12:00:00Z","end":"2026-02-10T14:00:00Z"}}}).to_string()), "?comparePeriod=previous_day").await?;
    assert_eq!(status, StatusCode::OK, "{result}");
    assert_eq!(result["value"], json!(30));
    assert_eq!(result["previousValue"], json!(1));
    assert_eq!(result["changePercent"], json!(2900));
    Ok(())
}

#[tokio::test]
async fn metric_compare_empty_query_value_skips() -> TestResult<()> {
    let f = Fixture::start().await?;
    seed(&f).await?;
    let router = f.router(true);
    let result = post(&router, METRIC_PATH, json!({"name":["llm"],"aggregation":"sum","filters":{"timestamp":{"start":"2026-02-10T12:00:00Z","end":"2026-02-10T14:00:00Z"}}})).await?;
    assert!(result.get("previousValue").is_none());
    let (status, result) = send(&router, METRIC_PATH, Body::from(json!({"name":["llm"],"aggregation":"sum","filters":{"timestamp":{"start":"2026-02-10T12:00:00Z","end":"2026-02-10T14:00:00Z"}}}).to_string()), "?comparePeriod=").await?;
    assert_eq!(status, StatusCode::OK, "{result}");
    assert!(result.get("previousValue").is_none());
    Ok(())
}

#[tokio::test]
async fn metric_compare_unknown_query_period_uses_duration_arm() -> TestResult<()> {
    let f = Fixture::start().await?;
    seed(&f).await?;
    let router = f.router(true);
    // Window [10:00, 14:00]; duration shift -> previous [06:00, 10:00] inclusive,
    // which contains m-duration (10:00, value 3) and excludes m-outside-window (09:00? no, inside).
    let (status, result) = send(&router, METRIC_PATH, Body::from(json!({"name":["llm"],"aggregation":"sum","filters":{"timestamp":{"start":"2026-02-10T10:00:00Z","end":"2026-02-10T14:00:00Z"}}}).to_string()), "?comparePeriod=nonsense").await?;
    assert_eq!(status, StatusCode::OK, "{result}");
    // Current window sum: m1 10 + m2 20 + m-duration 3 = 33.
    assert_eq!(result["value"], json!(33));
    // Previous window [06:00,10:00]: m-duration 3 + m-outside-window 100 = 103.
    assert_eq!(result["previousValue"], json!(103));
    Ok(())
}

#[tokio::test]
async fn metric_compare_repeated_query_key_is_truthy_array() -> TestResult<()> {
    let f = Fixture::start().await?;
    seed(&f).await?;
    let router = f.router(true);
    let (status, result) = send(&router, METRIC_PATH, Body::from(json!({"name":["llm"],"aggregation":"sum","filters":{"timestamp":{"start":"2026-02-10T12:00:00Z","end":"2026-02-10T14:00:00Z"}}}).to_string()), "?comparePeriod=a&comparePeriod=b").await?;
    assert_eq!(status, StatusCode::OK, "{result}");
    assert!(result.get("previousValue").is_some());
    Ok(())
}

#[tokio::test]
async fn metric_timestamp_exclusive_bounds() -> TestResult<()> {
    let f = Fixture::start().await?;
    seed(&f).await?;
    let router = f.router(true);
    let body = json!({"name":["llm"],"aggregation":"sum","filters":{"timestamp":{"start":"2026-02-10T12:00:00Z","end":"2026-02-10T14:00:00Z","startExclusive":true,"endExclusive":true}}});
    let result = post(&router, METRIC_PATH, body).await?;
    // Strictly inside (12:00, 14:00): nothing for llm except m2? m2 is exactly 14:00 excluded; only rows strictly between 12:00 and 14:00: none for llm (m-non-numeric gated).
    assert_eq!(result["value"], Value::Null);
    Ok(())
}

#[tokio::test]
async fn metric_zero_timestamp_skips_bound() -> TestResult<()> {
    let f = Fixture::start().await?;
    seed(&f).await?;
    let router = f.router(true);
    let result = post(&router, METRIC_PATH, json!({"name":["llm"],"aggregation":"sum","filters":{"timestamp":{"start":0}}})).await?;
    // start 0 coerces to epoch 0 as a real bound (>= 1970-01-01, which admits
    // every seeded row); end missing skips the upper bound entirely.
    // llm rows: 10 + 20 + 1 + 3 + 100 = 134 (non-numeric value gated out).
    assert_eq!(result["value"], json!(134));
    Ok(())
}

#[tokio::test]
async fn metric_tags_filter_containment() -> TestResult<()> {
    let f = Fixture::start().await?;
    seed(&f).await?;
    let router = f.router(true);
    let result = post(&router, METRIC_PATH, json!({"name":["llm"],"aggregation":"sum","filters":{"tags":["release"]}})).await?;
    // All llm rows carry the release tag: 10 + 20 + 1 + 3 + 100 = 134.
    assert_eq!(result["value"], json!(134));
    let result = post(&router, METRIC_PATH, json!({"name":["llm"],"aggregation":"sum","filters":{"tags":["nope"]}})).await?;
    assert_eq!(result["value"], Value::Null);
    Ok(())
}

#[tokio::test]
async fn metric_empty_name_array_rejected() -> TestResult<()> {
    let f = Fixture::start().await?;
    seed(&f).await?;
    let router = f.router(true);
    let (status, result) = send(&router, METRIC_PATH, Body::from(json!({"name":[],"aggregation":"sum"}).to_string()), "").await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(result["issues"][0]["message"], json!("Too small: expected array to have >=1 items"));
    Ok(())
}

#[tokio::test]
async fn root_body_type_validated_before_query_fallback() -> TestResult<()> {
    let f = Fixture::start().await?;
    seed(&f).await?;
    let router = f.router(true);
    let (status, result) = send(&router, METRIC_PATH, Body::from("[]".to_string()), "").await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(result["issues"][0]["message"].as_str().unwrap().contains("expected object, received array"));
    let (status, result) = send(&router, METRIC_PATH, Body::from("".to_string()), "").await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(result["issues"][0]["message"].as_str().unwrap().contains("received undefined"));
    Ok(())
}

#[tokio::test]
async fn non_local_gate_returns_501_after_body_validation() -> TestResult<()> {
    let f = Fixture::start().await?;
    seed(&f).await?;
    let router = f.router(false);
    let (status, result) = send(&router, METRIC_PATH, Body::from(json!({"name":["llm"],"aggregation":"sum"}).to_string()), "").await?;
    assert_eq!(status, StatusCode::NOT_IMPLEMENTED);
    assert_eq!(result["error"], json!(DOMAIN_UNAVAILABLE));
    let (status, result) = send(&router, METRIC_PATH, Body::from(json!({"name":["llm"],"aggregation":"bogus"}).to_string()), "").await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    Ok(())
}

#[tokio::test]
async fn feedback_type_empty_string_still_eq() -> TestResult<()> {
    let f = Fixture::start().await?;
    seed(&f).await?;
    let router = f.router(true);
    let result = post(&router, FEEDBACK_PATH, json!({"feedbackType":"","aggregation":"sum"})).await?;
    // Only f-empty-type carries feedbackType "".
    assert_eq!(result["value"], json!(6));
    let result = post(&router, FEEDBACK_PATH, json!({"feedbackType":"rating","aggregation":"sum"})).await?;
    // f1(4) + f2(2) + f-previous-day(1), no timestamp filter.
    assert_eq!(result["value"], json!(7));
    Ok(())
}

#[tokio::test]
async fn feedback_source_query_fallback_and_review_status_empty_skipped() -> TestResult<()> {
    let f = Fixture::start().await?;
    seed(&f).await?;
    let router = f.router(true);
    let (status, result) = send(&router, FEEDBACK_PATH, Body::from(json!({"feedbackType":"rating","aggregation":"sum"}).to_string()), "?feedbackSource=widget").await?;
    assert_eq!(status, StatusCode::OK, "{result}");
    // widget-source rating rows: f1(4) + f-previous-day(1).
    assert_eq!(result["value"], json!(5));
    let result = post(&router, FEEDBACK_PATH, json!({"feedbackType":"rating","aggregation":"sum","filters":{"reviewStatus":""}})).await?;
    // reviewStatus "" is falsy: no condition; every rating row counts: 4+2+1.
    assert_eq!(result["value"], json!(7));
    let result = post(&router, FEEDBACK_PATH, json!({"feedbackType":"rating","aggregation":"sum","filters":{"reviewStatus":"needs-review"}})).await?;
    assert_eq!(result["value"], json!(5));
    Ok(())
}

#[tokio::test]
async fn feedback_compare_previous_day_and_change_percent() -> TestResult<()> {
    let f = Fixture::start().await?;
    seed(&f).await?;
    let router = f.router(true);
    let (status, result) = send(&router, FEEDBACK_PATH, Body::from(json!({"feedbackType":"rating","aggregation":"sum","filters":{"timestamp":{"start":"2026-02-10T12:00:00Z","end":"2026-02-10T13:30:00Z"}}}).to_string()), "?comparePeriod=previous_day").await?;
    assert_eq!(status, StatusCode::OK, "{result}");
    assert_eq!(result["value"], json!(6));
    assert_eq!(result["previousValue"], json!(1));
    assert_eq!(result["changePercent"], json!(500));
    Ok(())
}

#[tokio::test]
async fn kind_isolation_logs_never_count() -> TestResult<()> {
    let f = Fixture::start().await?;
    seed(&f).await?;
    let router = f.router(true);
    let result = post(&router, METRIC_PATH, json!({"name":["llm","other"],"aggregation":"sum"})).await?;
    // No name filter: every metric row counts, logs excluded by kind gate.
    // 10 + 20 + 5 + 1 + 3 + 100 = 139 (non-numeric value gated out).
    assert_eq!(result["value"], json!(139));
    Ok(())
}
