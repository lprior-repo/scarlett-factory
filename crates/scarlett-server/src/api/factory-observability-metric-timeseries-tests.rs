use std::{error::Error, time::Duration};

use axum::{
    Extension, Router,
    body::{Body, to_bytes},
    http::{Method, Request, StatusCode, header},
};
use replay_db_rs::{ReplayDb, ToolPaths};
use serde_json::{Value, json};
use sqlx::PgPool;
use tokio::{
    sync::{Mutex, MutexGuard},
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
        crate::units::observability_store::install_for_test(&pool).await?;
        Ok(Self {
            db,
            pool,
            _isolated_admission,
        })
    }

    fn router(&self, enable: bool) -> Router {
        let storage = crate::units::factory_scarlett_api_agent_controller::test_support::storage_at(
            &self.db.url(),
        );
        self.router_with_pool(enable, storage.pool)
    }

    fn router_with_pool(&self, enable: bool, pool: PgPool) -> Router {
        let mut storage =
            crate::units::factory_scarlett_api_agent_controller::test_support::storage_at(
                &self.db.url(),
            );
        storage.pool = pool;
        let router = crate::units::test_app(storage);
        if enable {
            router.layer(Extension(
                crate::units::observability_store::LocalObservabilityForTest,
            ))
        } else {
            router
        }
    }

    async fn metric(&self, id: &str, timestamp: &str, payload: Value) -> TestResult<()> {
        sqlx::query("INSERT INTO scarlett_observability_events (kind,id,timestamp,payload,project_id) VALUES ('metric',$1,$2::text::timestamptz,$3,$4)")
            .bind(id).bind(timestamp).bind(payload)
            .bind(crate::units::observability_store::FIXTURE_PROJECT)
            .execute(&self.pool).await?;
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
        .header("x-scarlett-project", "00000000-0000-4000-8000-000000000001")
        .header(header::CONTENT_TYPE, content_type);
    let request = request
        .header(header::ORIGIN, origin.unwrap_or("http://localhost"))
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

const INTERVAL_ISSUE: &str = "Invalid option: expected one of \"1m\"|\"5m\"|\"15m\"|\"1h\"|\"1d\"";
const AGGREGATION_ISSUE: &str = "Invalid option: expected one of \"sum\"|\"avg\"|\"min\"|\"max\"|\"count\"|\"count_distinct\"|\"last\"";
const DISTINCT_COLUMN_REFINE_ISSUE: &str =
    "distinctColumn is required when aggregation is 'count_distinct'";
const GROUP_BY_TOO_SMALL: &str = "Too small: expected array to have >=1 items";

#[tokio::test]
async fn ungrouped_sum_buckets_rows_orders_points_and_summarises_cost() -> TestResult<()> {
    let f = Fixture::start().await?;
    let router = f.router(true);
    f.metric(
        "late-in-bucket",
        "2026-02-10T10:07:50Z",
        metric(3.0, 1.0, "USD"),
    )
    .await?;
    f.metric(
        "early-bucket",
        "2026-02-10T10:07:30Z",
        metric(2.0, 2.0, "USD"),
    )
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
async fn mixed_cost_unit_buckets_nullify_the_series_cost_unit() -> TestResult<()> {
    let f = Fixture::start().await?;
    let router = f.router(true);
    f.metric(
        "mixed-usd",
        "2026-02-10T10:00:00Z",
        metric(10.0, 1.0, "USD"),
    )
    .await?;
    f.metric("mixed-eur", "2026-02-10T10:30:00Z", metric(3.0, 6.0, "EUR"))
        .await?;
    f.metric("pure-usd", "2026-02-10T11:00:00Z", metric(4.0, 3.0, "USD"))
        .await?;
    let result = timeseries(
        &router,
        json!({"name":["latency"],"interval":"1h","aggregation":"sum"}),
    )
    .await?;
    assert_eq!(
        result,
        json!({"series":[{"name":"latency","costUnit":null,"points":[
            {"timestamp":"2026-02-10T10:00:00.000Z","value":13,"estimatedCost":7},
            {"timestamp":"2026-02-10T11:00:00.000Z","value":4,"estimatedCost":3}
        ]}]})
    );
    Ok(())
}

#[tokio::test]
async fn aggregate_cost_unit_rejects_unicode_whitespace() -> TestResult<()> {
    let f = Fixture::start().await?;
    let expression = crate::units::observability_numeric_aggregate::COST_UNIT_EXPRESSION;
    let sql = format!("SELECT {expression} FROM (SELECT $1::jsonb AS payload) fixture");
    for (label, expected) in [
        ("\t", None),
        ("\u{a0}", None),
        ("\t \u{2003}\u{85}", None),
        ("USD", Some("USD")),
    ] {
        let actual = sqlx::query_scalar::<_, Option<String>>(&sql)
            .bind(json!({"estimatedCost":1,"costUnit":label}))
            .fetch_one(&f.pool)
            .await?;
        assert_eq!(actual.as_deref(), expected, "label {label:?}");
    }
    Ok(())
}

#[tokio::test]
async fn priced_unknown_unit_only_nullifies_its_series() -> TestResult<()> {
    let f = Fixture::start().await?;
    let router = f.router(true);
    f.metric(
        "unknown",
        "2026-02-10T10:00:00Z",
        json!({"name":"latency","value":2,"estimatedCost":0,"labels":{"tier":"ambiguous"}}),
    )
    .await?;
    f.metric("known", "2026-02-10T11:00:00Z", json!({"name":"latency","value":1,"estimatedCost":1,"costUnit":"USD","labels":{"tier":"ambiguous"}})).await?;
    f.metric("clean", "2026-02-10T10:00:00Z", json!({"name":"latency","value":3,"estimatedCost":1,"costUnit":"USD","labels":{"tier":"clean"}})).await?;
    f.metric(
        "unpriced",
        "2026-02-10T11:00:00Z",
        json!({"name":"latency","value":4,"costUnit":"EUR","labels":{"tier":"clean"}}),
    )
    .await?;
    let result = timeseries(
        &router,
        json!({"name":["latency"],"interval":"1h","aggregation":"sum","groupBy":["tier"]}),
    )
    .await?;
    assert_eq!(
        result,
        json!({"series":[
            {"name":"ambiguous","costUnit":null,"points":[
                {"timestamp":"2026-02-10T10:00:00.000Z","value":2,"estimatedCost":0},
                {"timestamp":"2026-02-10T11:00:00.000Z","value":1,"estimatedCost":1}
            ]},
            {"name":"clean","costUnit":"USD","points":[
                {"timestamp":"2026-02-10T10:00:00.000Z","value":3,"estimatedCost":1},
                {"timestamp":"2026-02-10T11:00:00.000Z","value":4,"estimatedCost":null}
            ]}
        ]})
    );
    let result = timeseries(
        &router,
        json!({"name":["latency"],"interval":"1h","aggregation":"sum"}),
    )
    .await?;
    assert_eq!(
        result,
        json!({"series":[{"name":"latency","costUnit":null,"points":[
            {"timestamp":"2026-02-10T10:00:00.000Z","value":5,"estimatedCost":1},
            {"timestamp":"2026-02-10T11:00:00.000Z","value":5,"estimatedCost":1}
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
    f.metric(
        "untiered",
        "2026-02-10T12:00:00Z",
        json!({"name":"latency","value":99.0,"estimatedCost":1.0,"costUnit":"USD"}),
    )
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
    f.metric(
        "latency-a",
        "2026-02-10T10:00:00Z",
        json!({"name":"latency","value":1.0,"estimatedCost":0.0,"costUnit":"USD"}),
    )
    .await?;
    f.metric(
        "errors-a",
        "2026-02-10T11:30:00Z",
        json!({"name":"errors","value":2.0,"estimatedCost":0.0,"costUnit":"USD"}),
    )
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
async fn metric_ids_split_shared_name_series_by_canonical_event_id() -> TestResult<()> {
    let f = Fixture::start().await?;
    let router = f.router(true);
    f.metric(
        "event-a",
        "2026-02-10T10:00:00Z",
        json!({"metricId":"payload-id-a","name":"latency","value":2.0,"estimatedCost":1.0,"costUnit":"USD"}),
    )
    .await?;
    f.metric(
        "event-b",
        "2026-02-10T10:00:00Z",
        json!({"metricId":"payload-id-b","name":"latency","value":3.0,"estimatedCost":2.0,"costUnit":"USD"}),
    )
    .await?;
    let result = timeseries(
        &router,
        json!({"name":["latency"],"interval":"1h","aggregation":"sum","groupBy":["metricId"]}),
    )
    .await?;
    let mut series = result["series"].as_array().cloned().unwrap_or_default();
    series.sort_by(|left, right| left["name"].as_str().cmp(&right["name"].as_str()));
    assert_eq!(
        Value::Array(series),
        json!([
            {"name":"event-a","costUnit":"USD","points":[{"timestamp":"2026-02-10T10:00:00.000Z","value":2,"estimatedCost":1}]},
            {"name":"event-b","costUnit":"USD","points":[{"timestamp":"2026-02-10T10:00:00.000Z","value":3,"estimatedCost":2}]}
        ])
    );
    Ok(())
}

#[tokio::test]
async fn arbitrary_group_key_uses_label_and_omits_rows_without_it() -> TestResult<()> {
    let f = Fixture::start().await?;
    let router = f.router(true);
    f.metric(
        "labeled",
        "2026-02-10T10:00:00Z",
        json!({"name":"latency","value":2.0,"estimatedCost":1.0,"costUnit":"USD","labels":{"tenant":"one"}}),
    )
    .await?;
    f.metric(
        "unlabeled",
        "2026-02-10T10:00:00Z",
        json!({"name":"latency","value":3.0,"estimatedCost":2.0,"costUnit":"USD"}),
    )
    .await?;
    let result = timeseries(
        &router,
        json!({"name":["latency"],"interval":"1h","aggregation":"sum","groupBy":["tenant"]}),
    )
    .await?;
    assert_eq!(
        result,
        json!({"series":[{"name":"one","costUnit":"USD","points":[{"timestamp":"2026-02-10T10:00:00.000Z","value":2,"estimatedCost":1}]}]})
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
            json!({"name":["latency"],"interval":"1h","aggregation":"sum","groupBy":["tier"]})
                .to_string(),
        ),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{result}");
    assert_eq!(
        result,
        json!({"error":"Metric time series dimension exceeds the maximum length"})
    );
    Ok(())
}

#[tokio::test]
async fn deadline_returns_metric_timeseries_route_error() -> TestResult<()> {
    let f = Fixture::start().await?;
    let router = f.router(true).layer(Extension(
        super::factory_scarlett_api_observability::MetricTimeSeriesDeadlineForTest,
    ));
    let body = json!({"name":["latency"],"interval":"1h","aggregation":"sum"});
    let (status, result) = send(&router, Body::from(body.to_string()), None).await?;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{result}");
    assert_eq!(result, json!({"error":"Metric time series failed"}));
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

#[tokio::test]
async fn grouped_labels_with_delimiters_remain_distinct() -> TestResult<()> {
    let f = Fixture::start().await?;
    let router = f.router(true);
    f.metric(
        "first",
        "2026-02-10T10:00:00Z",
        json!({"name":"latency","value":2,"labels":{"first":"east|blue","second":"green"}}),
    )
    .await?;
    f.metric(
        "second",
        "2026-02-10T10:00:00Z",
        json!({"name":"latency","value":3,"labels":{"first":"east","second":"blue|green"}}),
    )
    .await?;
    let result = timeseries(
        &router,
        json!({"name":["latency"],"interval":"1h","aggregation":"sum","groupBy":["first","second"]}),
    )
    .await?;
    let series = result["series"].as_array().ok_or("missing series")?;
    assert_eq!(series.len(), 2);
    assert!(series.iter().any(|group| {
        group["name"] == r"east\|blue|green"
            && group["points"]
                == json!([{"timestamp":"2026-02-10T10:00:00.000Z","value":2,"estimatedCost":null}])
    }));
    assert!(series.iter().any(|group| {
        group["name"] == r"east|blue\|green"
            && group["points"]
                == json!([{"timestamp":"2026-02-10T10:00:00.000Z","value":3,"estimatedCost":null}])
    }));
    Ok(())
}

#[tokio::test]
async fn grouped_numeric_null_and_literal_null_marker_remain_distinct() -> TestResult<()> {
    let f = Fixture::start().await?;
    let router = f.router(true);
    f.metric(
        "missing",
        "2026-02-10T10:00:00Z",
        json!({"name":"latency","value":2,"labels":{"tag":r"\N"}}),
    )
    .await?;
    f.metric(
        "zero",
        "2026-02-10T10:00:00Z",
        json!({"name":"latency","value":3,"estimatedCost":0,"costUnit":"USD","labels":{"tag":r"\N"}}),
    )
    .await?;
    let result = timeseries(
        &router,
        json!({"name":["latency"],"interval":"1h","aggregation":"sum","groupBy":["estimatedCost","tag"]}),
    )
    .await?;
    let series = result["series"].as_array().ok_or("missing series")?;
    assert_eq!(series.len(), 2);
    assert!(series.iter().any(|group| {
        group["name"] == r"\N|\\N"
            && group["points"]
                == json!([{"timestamp":"2026-02-10T10:00:00.000Z","value":2,"estimatedCost":null}])
    }));
    assert!(series.iter().any(|group| {
        group["name"] == r"0|\\N"
            && group["points"]
                == json!([{"timestamp":"2026-02-10T10:00:00.000Z","value":3,"estimatedCost":0}])
    }));
    Ok(())
}

#[tokio::test]
async fn grouped_timestamps_in_the_same_second_remain_distinct() -> TestResult<()> {
    let f = Fixture::start().await?;
    let router = f.router(true);
    f.metric(
        "whole-second",
        "2026-02-10T10:00:00.000Z",
        json!({"name":"latency","value":2}),
    )
    .await?;
    f.metric(
        "one-millisecond-later",
        "2026-02-10T10:00:00.001Z",
        json!({"name":"latency","value":3}),
    )
    .await?;
    let result = timeseries(
        &router,
        json!({"name":["latency"],"interval":"1h","aggregation":"sum","groupBy":["timestamp"]}),
    )
    .await?;
    let series = result["series"].as_array().ok_or("missing series")?;
    assert_eq!(series.len(), 2);
    let whole = series
        .iter()
        .find(|group| {
            group["points"]
                == json!([{"timestamp":"2026-02-10T10:00:00.000Z","value":2,"estimatedCost":null}])
        })
        .and_then(|group| group["name"].as_str())
        .ok_or("missing whole-second group")?;
    let fractional = series
        .iter()
        .find(|group| {
            group["points"]
                == json!([{"timestamp":"2026-02-10T10:00:00.000Z","value":3,"estimatedCost":null}])
        })
        .and_then(|group| group["name"].as_str())
        .ok_or("missing fractional group")?;
    assert_eq!(fractional, format!("{whole} [001 ms]"));
    Ok(())
}

#[tokio::test]
async fn grouped_nullable_text_empty_and_literal_marker_remain_distinct() -> TestResult<()> {
    let f = Fixture::start().await?;
    let router = f.router(true);
    f.metric(
        "missing-environment",
        "2026-02-10T10:00:00Z",
        json!({"name":"latency","value":2}),
    )
    .await?;
    f.metric(
        "empty-environment",
        "2026-02-10T10:00:00Z",
        json!({"name":"latency","value":3,"environment":""}),
    )
    .await?;
    f.metric(
        "literal-environment",
        "2026-02-10T10:00:00Z",
        json!({"name":"latency","value":4,"environment":r"\N"}),
    )
    .await?;
    let result = timeseries(
        &router,
        json!({"name":["latency"],"interval":"1h","aggregation":"sum","groupBy":["environment"]}),
    )
    .await?;
    let series = result["series"].as_array().ok_or("missing series")?;
    assert_eq!(series.len(), 3);
    assert!(series.iter().any(|group| {
        group["name"] == r"\N"
            && group["points"]
                == json!([{"timestamp":"2026-02-10T10:00:00.000Z","value":2,"estimatedCost":null}])
    }));
    assert!(series.iter().any(|group| {
        group["name"] == ""
            && group["points"]
                == json!([{"timestamp":"2026-02-10T10:00:00.000Z","value":3,"estimatedCost":null}])
    }));
    assert!(series.iter().any(|group| {
        group["name"] == r"\\N"
            && group["points"]
                == json!([{"timestamp":"2026-02-10T10:00:00.000Z","value":4,"estimatedCost":null}])
    }));
    Ok(())
}

#[tokio::test]
async fn timestamp_grouping_aggregates_submillisecond_rows_at_wire_precision() -> TestResult<()> {
    let f = Fixture::start().await?;
    let router = f.router(true);
    f.metric(
        "first",
        "2026-02-10T10:00:00.000001Z",
        json!({"name":"latency","value":2}),
    )
    .await?;
    f.metric(
        "second",
        "2026-02-10T10:00:00.000002Z",
        json!({"name":"latency","value":3}),
    )
    .await?;
    f.metric(
        "next-millisecond",
        "2026-02-10T10:00:00.001Z",
        json!({"name":"latency","value":7}),
    )
    .await?;
    let result = timeseries(
        &router,
        json!({"name":["latency"],"interval":"1h","aggregation":"sum","groupBy":["timestamp"]}),
    )
    .await?;
    let series = result["series"].as_array().ok_or("missing series")?;
    assert_eq!(series.len(), 2);
    let first = series
        .iter()
        .find(|group| {
            group["points"]
                == json!([{"timestamp":"2026-02-10T10:00:00.000Z","value":5,"estimatedCost":null}])
        })
        .and_then(|group| group["name"].as_str())
        .ok_or("missing aggregated millisecond")?;
    let second = series
        .iter()
        .find(|group| {
            group["points"]
                == json!([{"timestamp":"2026-02-10T10:00:00.000Z","value":7,"estimatedCost":null}])
        })
        .and_then(|group| group["name"].as_str())
        .ok_or("missing next millisecond")?;
    assert_eq!(second, format!("{first} [001 ms]"));
    Ok(())
}
