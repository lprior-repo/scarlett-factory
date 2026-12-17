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
    sync::{Mutex, MutexGuard, Notify, watch},
    time::timeout,
};
use tower::ServiceExt as _;

const PATH: &str = "/api/observability/metrics/timeseries";
const LIMIT: Duration = Duration::from_secs(8);
pub(super) type TestResult<T> = Result<T, Box<dyn Error>>;
static METRIC_TIME_SERIES_FIXTURE: Mutex<()> = Mutex::const_new(());

pub(super) struct Fixture {
    db: ReplayDb,
    pool: PgPool,
    _isolated_admission: MutexGuard<'static, ()>,
}

impl Fixture {
    async fn start() -> TestResult<Self> {
        let _isolated_admission = METRIC_TIME_SERIES_FIXTURE.lock().await;
        let db = ReplayDb::start(ToolPaths::from_path()?).await?;
        let pool = PgPool::connect(&db.url()).await?;
        crate::fresh_schema::ensure_public_schema(&mut *pool.acquire().await?).await?;
        crate::units::observability_store::install(&pool).await?;
        Ok(Self {
            db,
            pool,
            _isolated_admission,
        })
    }

    fn router(&self, enable: bool) -> Router {
        let storage = crate::units::factory_mastra_api_agent_controller::test_support::storage_at(
            &self.db.url(),
        );
        self.router_with_pool(enable, storage.pool)
    }

    fn router_with_pool(&self, enable: bool, pool: PgPool) -> Router {
        let mut storage =
            crate::units::factory_mastra_api_agent_controller::test_support::storage_at(
                &self.db.url(),
            );
        storage.pool = pool;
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

    async fn metric(&self, id: &str, timestamp: &str, payload: Value) -> TestResult<()> {
        sqlx::query("INSERT INTO scarlett_observability_events (kind,id,timestamp,payload) VALUES ('metric',$1,$2::text::timestamptz,$3)")
            .bind(id).bind(timestamp).bind(payload).execute(&self.pool).await?;
        Ok(())
    }
}

pub(super) async fn send(
    router: &Router,
    raw: Body,
    origin: Option<&str>,
) -> TestResult<(StatusCode, Value)> {
    send_request(router, PATH, "application/json", raw, origin).await
}

pub(super) async fn send_path(
    router: &Router,
    path: &str,
    raw: Body,
) -> TestResult<(StatusCode, Value)> {
    send_request(router, path, "application/json", raw, None).await
}

async fn send_request(
    router: &Router,
    path: &str,
    content_type: &str,
    raw: Body,
    origin: Option<&str>,
) -> TestResult<(StatusCode, Value)> {
    let request = Request::builder()
        .method(Method::POST)
        .uri(path)
        .header(header::HOST, "localhost")
        .header(header::CONTENT_TYPE, content_type);
    let request = match origin {
        Some(origin) => request.header(header::ORIGIN, origin),
        None => request,
    }
    .body(raw)?;
    let response = timeout(LIMIT, router.clone().oneshot(request)).await??;
    let status = response.status();
    let bytes = timeout(LIMIT, to_bytes(response.into_body(), 64 * 1024)).await??;
    let value = serde_json::from_slice(&bytes)
        .map_err(|err| format!("{status}: {err}: {}", String::from_utf8_lossy(&bytes)))?;
    Ok((status, value))
}

async fn timeseries(router: &Router, body: Value) -> TestResult<Value> {
    let (status, result) = send(router, Body::from(body.to_string()), None).await?;
    assert_eq!(status, StatusCode::OK, "{body} -> {result}");
    Ok(result)
}

fn metric(value: f64, cost: f64, unit: &str) -> Value {
    json!({"name":"latency","value":value,"estimatedCost":cost,"costUnit":unit,"executionSource":"offline"})
}

const INTERVAL_ISSUE: &str =
    "Invalid option: expected one of \"1m\"|\"5m\"|\"15m\"|\"1h\"|\"1d\"";
const AGGREGATION_ISSUE: &str =
    "Invalid option: expected one of \"sum\"|\"avg\"|\"min\"|\"max\"|\"count\"|\"count_distinct\"|\"last\"";
const DISTINCT_COLUMN_REFINE_ISSUE: &str =
    "distinctColumn is required when aggregation is 'count_distinct'";
const GROUP_BY_TOO_SMALL: &str = "Too small: expected array to have >=1 items";

#[tokio::test]
async fn ungrouped_sum_buckets_rows_orders_points_and_summarises_cost() -> TestResult<()> {
    let f = Fixture::start().await?;
    let router = f.router(true);
    f.metric("late-in-bucket", "2026-02-10T10:07:50Z", metric(3.0, 1.0, "USD"))
        .await?;
    f.metric("early-bucket", "2026-02-10T10:07:30Z", metric(2.0, 2.0, "USD"))
        .await?;
    f.metric("next-hour", "2026-02-10T11:08:15Z", metric(4.0, 3.0, "USD"))
        .await?;
    let result = timeseries(
        &router,
        json!({"name":["latency"],"interval":"1h","aggregation":"sum"}),
    )
    .await?;
    assert_eq!(
        result,
        json!({"series":[{"name":"latency","costUnit":"USD","points":[
            {"timestamp":"2026-02-10T10:00:00.000Z","value":5,"estimatedCost":3},
            {"timestamp":"2026-02-10T11:00:00.000Z","value":4,"estimatedCost":3}
        ]}]})
    );
    Ok(())
}

#[tokio::test]
async fn grouped_by_label_names_series_and_applies_label_exclusions() -> TestResult<()> {
    let f = Fixture::start().await?;
    let router = f.router(true);
    f.metric("gold", "2026-02-10T10:00:00Z", json!({"name":"latency","value":10.0,"estimatedCost":5.0,"costUnit":"USD","labels":{"tier":"gold"}}))
        .await?;
    f.metric("silver", "2026-02-10T11:00:00Z", json!({"name":"latency","value":20.0,"estimatedCost":7.0,"costUnit":"USD","labels":{"tier":"silver"}}))
        .await?;
    // Row missing the grouped label key is excluded by pushLabelExclusions.
    f.metric("untiered", "2026-02-10T12:00:00Z", json!({"name":"latency","value":99.0,"estimatedCost":1.0,"costUnit":"USD"}))
        .await?;
    let result = timeseries(
        &router,
        json!({"name":["latency"],"interval":"1h","aggregation":"sum","groupBy":["tier"]}),
    )
    .await?;
    assert_eq!(
        result,
        json!({"series":[
            {"name":"gold","costUnit":"USD","points":[{"timestamp":"2026-02-10T10:00:00.000Z","value":10,"estimatedCost":5}]},
            {"name":"silver","costUnit":"USD","points":[{"timestamp":"2026-02-10T11:00:00.000Z","value":20,"estimatedCost":7}]}
        ]})
    );
    Ok(())
}

#[tokio::test]
async fn grouped_by_typed_column_uses_payload_projection() -> TestResult<()> {
    let f = Fixture::start().await?;
    let router = f.router(true);
    f.metric("latency-a", "2026-02-10T10:00:00Z", json!({"name":"latency","value":1.0,"estimatedCost":0.0,"costUnit":"USD"}))
        .await?;
    f.metric("errors-a", "2026-02-10T11:30:00Z", json!({"name":"errors","value":2.0,"estimatedCost":0.0,"costUnit":"USD"}))
        .await?;
    let result = timeseries(
        &router,
        json!({"name":["latency","errors"],"interval":"1h","aggregation":"avg","groupBy":["name"]}),
    )
    .await?;
    assert_eq!(
        result,
        json!({"series":[
            {"name":"latency","costUnit":"USD","points":[{"timestamp":"2026-02-10T10:00:00.000Z","value":1,"estimatedCost":0}]},
            {"name":"errors","costUnit":"USD","points":[{"timestamp":"2026-02-10T11:00:00.000Z","value":2,"estimatedCost":0}]}
        ]})
    );
    Ok(())
}

#[tokio::test]
async fn metric_id_uses_typed_projection_while_label_ties_and_bucket_boundaries_hold() -> TestResult<()> {
    let f = Fixture::start().await?;
    let router = f.router(true);
    f.metric("tie-a", "2026-02-10T10:00:00Z", json!({"metricId":"payload-tie-a","name":"latency","value":2.0,"estimatedCost":1.0,"costUnit":"USD","labels":{"metricId":"label-a","bucket":"shared"}}))
        .await?;
    f.metric("tie-b", "2026-02-10T10:00:00Z", json!({"metricId":"payload-tie-b","name":"latency","value":3.0,"estimatedCost":2.0,"costUnit":"USD","labels":{"metricId":"label-b","bucket":"shared"}}))
        .await?;
    f.metric("before-boundary", "2026-02-10T10:59:59Z", json!({"metricId":"payload-before-boundary","name":"latency","value":7.0,"estimatedCost":4.0,"costUnit":"USD","labels":{"metricId":"label-before","bucket":"shared"}}))
        .await?;
    f.metric("at-boundary", "2026-02-10T11:00:00Z", json!({"metricId":"payload-at-boundary","name":"latency","value":11.0,"estimatedCost":5.0,"costUnit":"USD","labels":{"metricId":"label-at","bucket":"shared"}}))
        .await?;
    let typed = timeseries(
        &router,
        json!({"name":["latency"],"interval":"1h","aggregation":"sum","groupBy":["metricId"]}),
    )
    .await?;
    let mut typed_series = typed["series"].as_array().cloned().unwrap_or_default();
    typed_series.sort_by(|left, right| left["name"].as_str().cmp(&right["name"].as_str()));
    assert_eq!(
        typed_series,
        json!([
            {"name":"at-boundary","costUnit":"USD","points":[{"timestamp":"2026-02-10T11:00:00.000Z","value":11,"estimatedCost":5}]},
            {"name":"before-boundary","costUnit":"USD","points":[{"timestamp":"2026-02-10T10:00:00.000Z","value":7,"estimatedCost":4}]},
            {"name":"tie-a","costUnit":"USD","points":[{"timestamp":"2026-02-10T10:00:00.000Z","value":2,"estimatedCost":1}]},
            {"name":"tie-b","costUnit":"USD","points":[{"timestamp":"2026-02-10T10:00:00.000Z","value":3,"estimatedCost":2}]}
        ])
    );
    let labels = timeseries(
        &router,
        json!({"name":["latency"],"interval":"1h","aggregation":"sum","groupBy":["bucket"]}),
    )
    .await?;
    assert_eq!(
        labels,
        json!({"series":[{"name":"shared","costUnit":"USD","points":[
            {"timestamp":"2026-02-10T10:00:00.000Z","value":12,"estimatedCost":7},
            {"timestamp":"2026-02-10T11:00:00.000Z","value":11,"estimatedCost":5}
        ]}]})
    );
    Ok(())
}

#[tokio::test]
async fn count_distinct_uses_distinct_column_projection() -> TestResult<()> {
    let f = Fixture::start().await?;
    let router = f.router(true);
    f.metric("cd-1", "2026-02-10T10:00:00Z", json!({"name":"latency","value":1.0,"estimatedCost":0.0,"costUnit":"USD","executionSource":"offline"}))
        .await?;
    f.metric("cd-2", "2026-02-10T10:10:00Z", json!({"name":"latency","value":1.0,"estimatedCost":0.0,"costUnit":"USD","executionSource":"online"}))
        .await?;
    f.metric("cd-3", "2026-02-10T10:20:00Z", json!({"name":"latency","value":1.0,"estimatedCost":0.0,"costUnit":"USD","executionSource":"offline"}))
        .await?;
    let result = timeseries(
        &router,
        json!({"name":["latency"],"interval":"1h","aggregation":"count_distinct","distinctColumn":"executionSource"}),
    )
    .await?;
    assert_eq!(
        result,
        json!({"series":[{"name":"latency","costUnit":"USD","points":[
            {"timestamp":"2026-02-10T10:00:00.000Z","value":2,"estimatedCost":0}
        ]}]})
    );
    Ok(())
}

#[tokio::test]
async fn zod_issue_order_matches_schema_key_order() -> TestResult<()> {
    let f = Fixture::start().await?;
    let router = f.router(true);
    let body = json!({
        "name": 3,
        "interval": "1w",
        "aggregation": "bogus",
        "filters": "x",
        "groupBy": []
    });
    let (status, result) = send(&router, Body::from(body.to_string()), None).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{result}");
    assert_eq!(
        result,
        json!({"error":"Invalid request body","issues":[
            {"field":"name","message":"Invalid input: expected array, received number"},
            {"field":"interval","message":INTERVAL_ISSUE},
            {"field":"aggregation","message":AGGREGATION_ISSUE},
            {"field":"filters","message":"Invalid input: expected object, received string"},
            {"field":"groupBy","message":GROUP_BY_TOO_SMALL}
        ]})
    );
    Ok(())
}

#[tokio::test]
async fn missing_interval_and_aggregation_report_enum_issues_not_required() -> TestResult<()> {
    let f = Fixture::start().await?;
    let router = f.router(true);
    let (status, result) = send(
        &router,
        Body::from(json!({"name":["latency"]}).to_string()),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{result}");
    assert_eq!(
        result["issues"],
        json!([
            {"field":"interval","message":INTERVAL_ISSUE},
            {"field":"aggregation","message":AGGREGATION_ISSUE}
        ])
    );
    Ok(())
}

#[tokio::test]
async fn count_distinct_without_distinct_column_reports_refine_issue() -> TestResult<()> {
    let f = Fixture::start().await?;
    let router = f.router(true);
    let (status, result) = send(
        &router,
        Body::from(
            json!({"name":["latency"],"interval":"1h","aggregation":"count_distinct"}).to_string(),
        ),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{result}");
    assert_eq!(
        result["issues"],
        json!([{"field":"distinctColumn","message":DISTINCT_COLUMN_REFINE_ISSUE}])
    );
    Ok(())
}

#[tokio::test]
async fn group_by_string_query_fallback_reproduces_pinned_throw() -> TestResult<()> {
    let f = Fixture::start().await?;
    let router = f.router(true);
    let (status, result) = send_path(
        &router,
        &format!("{PATH}?groupBy=name"),
        Body::from(json!({"name":["latency"],"interval":"1h","aggregation":"sum"}).to_string()),
    )
    .await?;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{result}");
    assert_eq!(result, json!({"error":"groupBy.map is not a function"}));
    Ok(())
}

#[tokio::test]
async fn oversized_label_dimension_trips_dimension_budget() -> TestResult<()> {
    let f = Fixture::start().await?;
    let router = f.router(true);
    let big = "x".repeat(5000);
    f.metric("big-dim", "2026-02-10T10:00:00Z", json!({"name":"latency","value":1.0,"estimatedCost":0.0,"costUnit":"USD","labels":{"tier":big}}))
        .await?;
    let (status, result) = send(
        &router,
        Body::from(
            json!({"name":["latency"],"interval":"1h","aggregation":"sum","groupBy":["tier"]}).to_string(),
        ),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{result}");
    assert_eq!(result, json!({"error":"Metric time series dimension exceeds the maximum length"}));
    Ok(())
}

#[tokio::test]
async fn validation_precedes_storage_and_disabled_store_reports_pinned_501() -> TestResult<()> {
    let f = Fixture::start().await?;
    let disabled = f.router(false);
    let invalid = json!({"name":["latency"],"interval":"2h","aggregation":"sum"});
    let (status, result) = send(&disabled, Body::from(invalid.to_string()), None).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{result}");
    assert_eq!(
        result["issues"],
        json!([{"field":"interval","message":INTERVAL_ISSUE}])
    );
    let valid = json!({"name":["latency"],"interval":"1h","aggregation":"sum"});
    let (status, result) = send(&disabled, Body::from(valid.to_string()), None).await?;
    assert_eq!(status, StatusCode::NOT_IMPLEMENTED, "{result}");
    assert_eq!(
        result,
        json!({"error":"Observability storage domain is not available"})
    );
    Ok(())
}