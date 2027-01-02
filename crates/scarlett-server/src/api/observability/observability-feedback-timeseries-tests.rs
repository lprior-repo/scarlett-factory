use std::{error::Error, time::Duration};

#[path = "observability-feedback-timeseries-tests-budget.rs"]
mod budget;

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

const PATH: &str = "/api/observability/feedback/timeseries";
const LIMIT: Duration = Duration::from_secs(8);
pub(super) type TestResult<T> = Result<T, Box<dyn Error>>;
static TIME_SERIES_FIXTURE: Mutex<()> = Mutex::const_new(());

pub(super) struct Fixture {
    db: ReplayDb,
    pool: PgPool,
    _isolated_admission: MutexGuard<'static, ()>,
}

impl Fixture {
    async fn start() -> TestResult<Self> {
        let _isolated_admission = TIME_SERIES_FIXTURE.lock().await;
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
        let storage = crate::units::agent_controller::test_support::storage_at(&self.db.url());
        self.router_with_pool(enable, storage.pool)
    }

    fn router_with_pool(&self, enable: bool, pool: PgPool) -> Router {
        let mut storage = crate::units::agent_controller::test_support::storage_at(&self.db.url());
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

    async fn event(&self, id: &str, timestamp: &str, mut payload: Value) -> TestResult<()> {
        if let Some(fields) = payload.as_object_mut() {
            fields.entry("organizationId").or_insert_with(|| json!("local"));
            fields.entry("userId").or_insert_with(|| json!("local"));
        }
        sqlx::query("INSERT INTO scarlett_observability_events (kind,id,timestamp,payload,project_id) VALUES ('feedback',$1,$2::text::timestamptz,$3,$4)")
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

pub(super) async fn send_request(
    router: &Router,
    path: &str,
    content_type: &str,
    raw: Body,
    origin: Option<&str>,
) -> TestResult<(StatusCode, Value)> {
    let request = Request::builder()
        .extension(crate::connection_metadata::loopback())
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

pub(super) async fn timeseries(router: &Router, body: Value) -> TestResult<Value> {
    let (status, result) = send(router, Body::from(body.to_string()), None).await?;
    assert_eq!(status, StatusCode::OK, "{body} -> {result}");
    Ok(result)
}

pub(super) fn fb(score: f64) -> Value {
    json!({"feedbackType":"judge", "feedbackSource":"offline", "executionSource":"offline", "value":score})
}

pub(super) async fn wait_for_feedback_block(
    pool: &PgPool,
    blocker_pid: i32,
    expected: i64,
) -> TestResult<()> {
    timeout(Duration::from_secs(3), async {
        loop {
            let blocked: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM pg_stat_activity WHERE $1 = ANY(pg_blocking_pids(pid)) AND query LIKE '%scarlett_observability_events%'",
            ).bind(blocker_pid).fetch_one(pool).await?;
            if blocked == expected {
                break Ok::<(), sqlx::Error>(());
            }
            tokio::task::yield_now().await;
        }
    }).await??;
    Ok(())
}

#[tokio::test]
async fn ungrouped_sum_buckets_rows_and_orders_points_by_bucket() -> TestResult<()> {
    let f = Fixture::start().await?;
    let router = f.router(true);
    f.event("late-in-bucket", "2026-02-10T10:07:50Z", fb(3.0))
        .await?;
    f.event("early-bucket", "2026-02-10T10:07:30Z", fb(2.0))
        .await?;
    f.event("next-minute", "2026-02-10T10:08:15Z", fb(4.0))
        .await?;
    let result = timeseries(
        &router,
        json!({"feedbackType":"judge","interval":"1m","aggregation":"sum"}),
    )
    .await?;
    assert_eq!(
        result,
        json!({"series":[{"name":"judge","points":[
            {"timestamp":"2026-02-10T10:07:00.000Z","value":5},
            {"timestamp":"2026-02-10T10:08:00.000Z","value":4}
        ]}]})
    );
    Ok(())
}

#[tokio::test]
async fn ungrouped_name_follows_pinned_source_truthiness_gate() -> TestResult<()> {
    let f = Fixture::start().await?;
    let router = f.router(true);
    f.event("with-source", "2026-02-10T10:00:00Z", fb(2.0))
        .await?;
    let result = timeseries(
        &router,
        json!({"feedbackType":"judge","interval":"1h","aggregation":"sum","feedbackSource":"offline"}),
    )
    .await?;
    assert_eq!(
        result,
        json!({"series":[{"name":"judge|offline","points":[
            {"timestamp":"2026-02-10T10:00:00.000Z","value":2}
        ]}]})
    );
    let bare = timeseries(
        &router,
        json!({"feedbackType":"judge","interval":"1h","aggregation":"sum"}),
    )
    .await?;
    assert_eq!(bare["series"][0]["name"], json!("judge"));
    let empty = timeseries(
        &router,
        json!({"feedbackType":"judge","interval":"1h","aggregation":"sum","feedbackSource":""}),
    )
    .await?;
    assert_eq!(empty["series"][0]["name"], json!("judge"));
    Ok(())
}

#[tokio::test]
async fn empty_scope_returns_one_empty_series_named_by_the_gate() -> TestResult<()> {
    let f = Fixture::start().await?;
    let router = f.router(true);
    let result = timeseries(
        &router,
        json!({"feedbackType":"judge","interval":"1h","aggregation":"sum"}),
    )
    .await?;
    assert_eq!(result, json!({"series":[{"name":"judge","points":[]}]}));
    Ok(())
}

#[tokio::test]
async fn filtered_scope_returns_only_matching_rows() -> TestResult<()> {
    let f = Fixture::start().await?;
    let router = f.router(true);
    f.event("match", "2026-02-10T10:00:00Z", fb(2.0)).await?;
    f.event("other-type", "2026-02-10T10:00:30Z", {
        let mut payload = fb(9.0);
        payload["feedbackType"] = json!("comment");
        payload
    })
    .await?;
    f.event("other-source", "2026-02-10T10:00:45Z", {
        let mut payload = fb(5.0);
        payload["feedbackSource"] = json!("cli");
        payload
    })
    .await?;
    let result = timeseries(
        &router,
        json!({"feedbackType":"judge","interval":"1h","aggregation":"sum","feedbackSource":"offline"}),
    )
    .await?;
    assert_eq!(
        result,
        json!({"series":[{"name":"judge|offline","points":[
            {"timestamp":"2026-02-10T10:00:00.000Z","value":2}
        ]}]})
    );
    Ok(())
}

#[tokio::test]
async fn zod_issue_order_matches_schema_key_order() -> TestResult<()> {
    let f = Fixture::start().await?;
    let router = f.router(true);
    let (status, missing) = send(&router, Body::from(r#"{"feedbackType":"judge"}"#), None).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{missing}");
    assert_eq!(
        missing,
        json!({"error":"Invalid request body","issues":[
            {"field":"interval","message":"Invalid option: expected one of \"1m\"|\"5m\"|\"15m\"|\"1h\"|\"1d\""},
            {"field":"aggregation","message":"Invalid option: expected one of \"sum\"|\"avg\"|\"min\"|\"max\"|\"count\"|\"count_distinct\"|\"last\""}
        ]})
    );
    let body = json!({
        "feedbackType": 3,
        "feedbackSource": 5,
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
            {"field":"feedbackType","message":"Invalid input: expected string, received number"},
            {"field":"feedbackSource","message":"Invalid input: expected string, received number"},
            {"field":"interval","message":"Invalid option: expected one of \"1m\"|\"5m\"|\"15m\"|\"1h\"|\"1d\""},
            {"field":"aggregation","message":"Invalid option: expected one of \"sum\"|\"avg\"|\"min\"|\"max\"|\"count\"|\"count_distinct\"|\"last\""},
            {"field":"filters","message":"Invalid input: expected object, received string"},
            {"field":"groupBy","message":"Too small: expected array to have >=1 items"}
        ]})
    );
    Ok(())
}

#[tokio::test]
async fn groupby_array_issues_follow_pinned_array_schema() -> TestResult<()> {
    let f = Fixture::start().await?;
    let router = f.router(true);
    let (status, result) = send(
        &router,
        Body::from(
            json!({"feedbackType":"judge","interval":"1h","aggregation":"sum","groupBy":"entityName"})
                .to_string(),
        ),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{result}");
    assert_eq!(
        result["issues"],
        json!([{"field":"groupBy","message":"Invalid input: expected array, received string"}])
    );
    let (status, result) = send(
        &router,
        Body::from(
            json!({"feedbackType":"judge","interval":"1h","aggregation":"sum","groupBy":[3]})
                .to_string(),
        ),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{result}");
    assert_eq!(
        result["issues"],
        json!([{"field":"groupBy.0","message":"Invalid input: expected string, received number"}])
    );
    Ok(())
}

#[tokio::test]
async fn raw_body_and_root_shape_issues_match_pinned_dispatch() -> TestResult<()> {
    let f = Fixture::start().await?;
    let router = f.router(true);
    let (status, result) = send(&router, Body::from(""), None).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{result}");
    assert_eq!(
        result,
        json!({"error":"Invalid request body","issues":[{"field":"root","message":"Invalid input: expected object, received undefined"}]})
    );
    let (status, result) = send(&router, Body::from("null"), None).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{result}");
    assert_eq!(
        result,
        json!({"error":"Invalid request body","issues":[{"field":"root","message":"Invalid input: expected object, received null"}]})
    );
    let (status, result) = send(&router, Body::from("[]"), None).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{result}");
    assert_eq!(
        result,
        json!({"error":"Invalid request body","issues":[{"field":"root","message":"Invalid input: expected object, received array"}]})
    );
    let (status, result) = send(&router, Body::from("{\"feedbackType\":}"), None).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{result}");
    assert_eq!(result["error"], json!("Invalid request body"));
    assert_eq!(result["issues"][0]["field"], json!("body"));
    Ok(())
}

#[tokio::test]
async fn validation_precedes_storage_and_disabled_store_reports_pinned_501() -> TestResult<()> {
    let f = Fixture::start().await?;
    let disabled = f.router(false);
    let invalid = json!({"feedbackType":3,"interval":"1h","aggregation":"sum"});
    let (status, result) = send(&disabled, Body::from(invalid.to_string()), None).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{result}");
    assert_eq!(
        result["issues"],
        json!([{"field":"feedbackType","message":"Invalid input: expected string, received number"}])
    );
    let valid = json!({"feedbackType":"judge","interval":"1h","aggregation":"sum"});
    let (status, result) = send(&disabled, Body::from(valid.to_string()), None).await?;
    assert_eq!(status, StatusCode::NOT_IMPLEMENTED, "{result}");
    assert_eq!(
        result,
        json!({"error":"Observability storage domain is not available"})
    );
    let (status, result) = send(&f.router(true), Body::from(vec![b' '; 262_145]), None).await?;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE, "{result}");
    let (status, result) = send(
        &f.router(true),
        Body::from(valid.to_string()),
        Some("https://foreign.invalid"),
    )
    .await?;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "{result}");
    assert_eq!(result, json!({"error":"Authentication required."}));
    Ok(())
}

#[tokio::test]
async fn body_wins_over_query_and_query_group_by_string_throws_pinned_type_error() -> TestResult<()>
{
    let f = Fixture::start().await?;
    let router = f.router(true);
    let when = "2026-02-10T10:00:00Z";
    f.event("offline", when, fb(9.0)).await?;
    let mut manual = fb(2.0);
    manual["feedbackSource"] = json!("manual");
    f.event("manual", when, manual).await?;
    let path = format!("{PATH}?feedbackType=wrong&interval=5m&aggregation=count");
    let base = json!({"feedbackType":"judge","interval":"1h","aggregation":"sum"});
    let (status, result) = send_request(
        &router,
        &path,
        "application/json",
        Body::from(base.to_string()),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{result}");
    assert_eq!(
        result,
        json!({"series":[{"name":"judge","points":[{"timestamp":"2026-02-10T10:00:00.000Z","value":11}]}]})
    );
    let with_source = json!({"feedbackType":"judge","interval":"1h","aggregation":"sum","feedbackSource":"offline"});
    let (status, result) = send_request(
        &router,
        &path,
        "application/json",
        Body::from(with_source.to_string()),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{result}");
    assert_eq!(
        result,
        json!({"series":[{"name":"judge|offline","points":[{"timestamp":"2026-02-10T10:00:00.000Z","value":9}]}]})
    );
    let throw_path = format!("{PATH}?groupBy=entityName");
    let (status, result) = send_request(
        &router,
        &throw_path,
        "application/json",
        Body::from(base.to_string()),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{result}");
    assert_eq!(result, json!({"error":"groupBy.map is not a function"}));
    Ok(())
}

#[tokio::test]
async fn repeated_query_feedback_source_binds_a_postgres_array_literal() -> TestResult<()> {
    let f = Fixture::start().await?;
    let router = f.router(true);
    let when = "2026-02-10T10:00:00Z";
    for (id, source, value) in [
        ("manual", "manual", 7.0),
        ("human", "human review", 3.0),
        ("other", "other-source", 9.0),
    ] {
        let mut payload = fb(value);
        payload["feedbackSource"] = json!(source);
        f.event(id, when, payload).await?;
    }
    let (status, result) = send_request(
        &router,
        &format!("{PATH}?feedbackSource=manual&feedbackSource=human%20review"),
        "application/json",
        Body::from(json!({"feedbackType":"judge","interval":"1h","aggregation":"sum"}).to_string()),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{result}");
    assert_eq!(
        result,
        json!({"series":[{"name":"judge|manual,human review","points":[]}]}),
        "pinned scalar equality against the array-literal text value matches no row"
    );
    Ok(())
}

#[tokio::test]
async fn grouped_series_keep_first_seen_order_and_pinned_names() -> TestResult<()> {
    let f = Fixture::start().await?;
    let router = f.router(true);
    f.event("alpha-a", "2026-02-10T10:00:00Z", {
        let mut payload = fb(1.0);
        payload["entityName"] = json!("alpha");
        payload
    })
    .await?;
    f.event("beta-a", "2026-02-10T10:01:00Z", {
        let mut payload = fb(2.0);
        payload["entityName"] = json!("beta");
        payload
    })
    .await?;
    f.event("alpha-b", "2026-02-10T10:02:00Z", {
        let mut payload = fb(3.0);
        payload["entityName"] = json!("alpha");
        payload
    })
    .await?;
    let result = timeseries(
        &router,
        json!({"feedbackType":"judge","interval":"1m","aggregation":"sum","groupBy":["entityName"]}),
    )
    .await?;
    assert_eq!(
        result,
        json!({"series":[
            {"name":"alpha","points":[
                {"timestamp":"2026-02-10T10:00:00.000Z","value":1},
                {"timestamp":"2026-02-10T10:02:00.000Z","value":3}
            ]},
            {"name":"beta","points":[
                {"timestamp":"2026-02-10T10:01:00.000Z","value":2}
            ]}
        ]})
    );
    Ok(())
}

#[tokio::test]
async fn grouped_feedback_id_uses_the_storage_record_identity() -> TestResult<()> {
    let f = Fixture::start().await?;
    let router = f.router(true);
    let mut payload = fb(2.0);
    payload["feedbackId"] = json!("payload-id");
    f.event("db-id", "2026-02-10T10:00:00Z", payload).await?;
    let result = timeseries(
        &router,
        json!({
            "feedbackType":"judge", "interval":"1h", "aggregation":"sum", "groupBy":["feedbackId"]
        }),
    )
    .await?;
    assert_eq!(
        result,
        json!({"series":[{"name":"db-id", "points":[
            {"timestamp":"2026-02-10T10:00:00.000Z", "value":2}
        ]}]})
    );
    Ok(())
}

#[tokio::test]
async fn grouped_value_number_uses_measure_semantics() -> TestResult<()> {
    let f = Fixture::start().await?;
    let router = f.router(true);
    f.event("v1", "2026-02-10T10:00:00Z", fb(1.0)).await?;
    f.event("v05", "2026-02-10T10:01:00Z", fb(0.5)).await?;
    f.event("vtiny", "2026-02-10T10:02:00Z", fb(1e-7)).await?;
    f.event("vlarge", "2026-02-10T10:03:00Z", fb(1e21)).await?;
    let result = timeseries(
        &router,
        json!({"feedbackType":"judge","interval":"1m","aggregation":"sum","groupBy":["valueNumber"]}),
    )
    .await?;
    assert_eq!(
        result,
        json!({"series":[
            {"name":"1","points":[{"timestamp":"2026-02-10T10:00:00.000Z","value":1}]},
            {"name":"0.5","points":[{"timestamp":"2026-02-10T10:01:00.000Z","value":0.5}]},
            {"name":"1e-7","points":[{"timestamp":"2026-02-10T10:02:00.000Z","value":1e-7}]},
            {"name":"1e+21","points":[{"timestamp":"2026-02-10T10:03:00.000Z","value":1e21}]}
        ]})
    );
    Ok(())
}

#[tokio::test]
async fn bucket_projection_handles_extreme_pg_dates_without_chrono_decode() -> TestResult<()> {
    let f = Fixture::start().await?;
    let router = f.router(true);
    f.event("in-clip", "270000-01-01T00:00:00Z", fb(4.0))
        .await?;
    let body = json!({"feedbackType":"judge","interval":"1h","aggregation":"sum"});
    assert_eq!(
        timeseries(&router, body.clone()).await?,
        json!({"series":[{"name":"judge","points":[
            {"timestamp":"+270000-01-01T00:00:00.000Z","value":4}
        ]}]})
    );
    f.event("out-of-clip", "280000-01-01T00:00:00Z", fb(2.0))
        .await?;
    let (status, payload) = send(&router, Body::from(body.to_string()), None).await?;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{payload}");
    assert_eq!(
        payload,
        json!({"error":"Feedback time series date is outside the supported range"})
    );
    Ok(())
}

#[tokio::test]
async fn grouped_names_follow_js_date_and_null_semantics() -> TestResult<()> {
    let f = Fixture::start().await?;
    let router = f.router(true);
    let mut ts_payload = fb(4.0);
    ts_payload["feedbackType"] = json!("ts-col");
    f.event("ts", "2026-02-01T00:07:30.000001Z", ts_payload.clone())
        .await?;
    f.event("ts2", "2026-02-01T00:07:30.000002Z", ts_payload)
        .await?;
    use crate::units::observability_feedback_timeseries::FeedbackTimeSeriesZone;
    let body = json!({"feedbackType":"ts-col","interval":"1m","aggregation":"sum","groupBy":["timestamp"]});
    for (zone, name) in [
        (
            "UTC",
            "Sun Feb 01 2026 00:07:30 GMT+0000 (Coordinated Universal Time)",
        ),
        (
            "America/Chicago",
            "Sat Jan 31 2026 18:07:30 GMT-0600 (Central Standard Time)",
        ),
    ] {
        let zoned = router
            .clone()
            .layer(Extension(FeedbackTimeSeriesZone(zone)));
        assert_eq!(
            timeseries(&zoned, body.clone()).await?,
            json!({"series":[{"name":name,"points":[
                {"timestamp":"2026-02-01T00:07:00.000Z","value":4},
                {"timestamp":"2026-02-01T00:07:00.000Z","value":4}
            ]}]})
        );
    }
    let mut null_name = fb(5.0);
    null_name["feedbackType"] = json!("names-col");
    f.event("null-name", "2026-02-10T10:03:00Z", null_name)
        .await?;
    let mut empty_name = fb(6.0);
    empty_name["feedbackType"] = json!("names-col");
    empty_name["entityName"] = json!("");
    f.event("empty-name", "2026-02-10T10:04:00Z", empty_name)
        .await?;
    let result = timeseries(
        &router,
        json!({"feedbackType":"names-col","interval":"1m","aggregation":"sum","groupBy":["entityName"]}),
    )
    .await?;
    assert_eq!(
        result,
        json!({"series":[
            {"name":"","points":[
                {"timestamp":"2026-02-10T10:03:00.000Z","value":5}
            ]},
            {"name":"","points":[
                {"timestamp":"2026-02-10T10:04:00.000Z","value":6}
            ]}
        ]})
    );
    Ok(())
}

#[tokio::test]
async fn distinct_dimension_tuples_stay_separate_despite_equal_display_names() -> TestResult<()> {
    let f = Fixture::start().await?;
    let router = f.router(true);
    f.event("tuple-a", "2026-02-10T10:00:00Z", {
        let mut payload = fb(1.0);
        payload["entityName"] = json!("a|b");
        payload["comment"] = json!("c");
        payload
    })
    .await?;
    f.event("tuple-b", "2026-02-10T10:01:00Z", {
        let mut payload = fb(2.0);
        payload["entityName"] = json!("a");
        payload["comment"] = json!("b|c");
        payload
    })
    .await?;
    let result = timeseries(
        &router,
        json!({"feedbackType":"judge","interval":"1m","aggregation":"sum","groupBy":["entityName","comment"]}),
    )
    .await?;
    assert_eq!(
        result,
        json!({"series":[
            {"name":"a|b|c","points":[
                {"timestamp":"2026-02-10T10:00:00.000Z","value":1}
            ]},
            {"name":"a|b|c","points":[
                {"timestamp":"2026-02-10T10:01:00.000Z","value":2}
            ]}
        ]})
    );
    Ok(())
}

#[tokio::test]
async fn aggregation_variants_match_pinned_sql_arms() -> TestResult<()> {
    let f = Fixture::start().await?;
    let router = f.router(true);
    f.event("a", "2026-02-10T10:00:00Z", fb(2.0)).await?;
    f.event("b", "2026-02-10T10:00:30Z", fb(3.0)).await?;
    f.event("c", "2026-02-10T10:00:59Z", fb(10.0)).await?;
    let base = json!({"feedbackType":"judge","interval":"1m"});
    let expected = [
        ("sum", 15.0),
        ("avg", 5.0),
        ("min", 2.0),
        ("max", 10.0),
        ("count", 3.0),
        ("count_distinct", 15.0),
    ];
    for (aggregation, value) in expected {
        let mut body = base.clone();
        body["aggregation"] = json!(aggregation);
        let result = timeseries(&router, body).await?;
        assert_eq!(
            result["series"][0]["points"][0]["value"].as_f64(),
            Some(value),
            "{aggregation}"
        );
    }
    let mut body = base.clone();
    body["aggregation"] = json!("last");
    let result = timeseries(&router, body).await?;
    assert_eq!(
        result["series"][0]["points"][0]["value"].as_f64(),
        Some(10.0)
    );
    Ok(())
}

#[tokio::test]
async fn groupby_throw_messages_are_verbatim_pinned_storage_errors() -> TestResult<()> {
    let f = Fixture::start().await?;
    let router = f.router(true);
    for (key, message) in [
        ("metadata", "Invalid groupBy column(s): metadata"),
        ("tags", "Invalid groupBy column(s): tags"),
        ("scope", "Invalid groupBy column(s): scope"),
        ("bogus", "Invalid groupBy column(s): bogus"),
    ] {
        let body =
            json!({"feedbackType":"judge","interval":"1h","aggregation":"sum","groupBy":[key]});
        let (status, result) = send(&router, Body::from(body.to_string()), None).await?;
        assert_eq!(
            status,
            StatusCode::INTERNAL_SERVER_ERROR,
            "{body} -> {result}"
        );
        assert_eq!(result, json!({"error": message}), "{body} -> {result}");
    }
    let body = json!({"feedbackType":"judge","interval":"1h","aggregation":"sum","groupBy":["feedbackId","nope"]});
    let (status, result) = send(&router, Body::from(body.to_string()), None).await?;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{result}");
    assert_eq!(result, json!({"error":"Invalid groupBy column(s): nope"}));
    Ok(())
}

#[tokio::test]
async fn filters_scope_rows_like_pinned_push_order() -> TestResult<()> {
    let f = Fixture::start().await?;
    let router = f.router(true);
    f.event("a", "2026-02-10T10:00:00Z", {
        let mut payload = fb(2.0);
        payload["tags"] = json!(["release"]);
        payload
    })
    .await?;
    f.event("b", "2026-02-10T10:00:30Z", {
        let mut payload = fb(4.0);
        payload["tags"] = json!(["review"]);
        payload
    })
    .await?;
    f.event("c", "2026-02-10T10:01:00Z", {
        let mut payload = fb(100.0);
        payload["feedbackType"] = json!("other-judge");
        payload["tags"] = json!(["release"]);
        payload
    })
    .await?;
    f.event("d", "2026-02-10T10:01:30Z", {
        let mut payload = fb(100.0);
        payload["feedbackSource"] = json!("other-source");
        payload["tags"] = json!(["release"]);
        payload
    })
    .await?;
    f.event("e", "2026-02-10T10:02:00Z", {
        let mut payload = fb(7.0);
        let object = payload.as_object_mut().ok_or("feedback payload missing")?;
        object.remove("feedbackSource");
        object.remove("executionSource");
        object.insert("source".into(), json!("cli"));
        object.insert("tags".into(), json!(["release"]));
        payload
    })
    .await?;
    let body = json!({"feedbackType":"judge","interval":"1h","aggregation":"sum","filters":{"source":"offline","tags":["release"]}});
    let result = timeseries(&router, body).await?;
    assert_eq!(
        result,
        json!({"series":[{"name":"judge","points":[
            {"timestamp":"2026-02-10T10:00:00.000Z","value":2}
        ]}]}),
        "feedbackSource fallback to source, tags containment and feedbackType identity all apply; row b fails the tags filter"
    );
    let exec_body = json!({"feedbackType":"judge","interval":"1h","aggregation":"sum","filters":{"executionSource":"offline","tags":["release"]}});
    let result = timeseries(&router, exec_body).await?;
    assert_eq!(
        result,
        json!({"series":[{"name":"judge","points":[
            {"timestamp":"2026-02-10T10:00:00.000Z","value":102}
        ]}]}),
        "executionSource projection includes rows a and d, excludes source-only row e"
    );
    let cli_body = json!({"feedbackType":"judge","interval":"1h","aggregation":"sum","filters":{"executionSource":"cli","tags":["release"]}});
    let result = timeseries(&router, cli_body).await?;
    assert_eq!(
        result,
        json!({"series":[{"name":"judge","points":[
            {"timestamp":"2026-02-10T10:00:00.000Z","value":7}
        ]}]}),
        "executionSource falls back to source for row e"
    );
    Ok(())
}

#[tokio::test]
async fn timestamp_bounds_use_raw_column_shared_coercion_and_exact_operators() -> TestResult<()> {
    let f = Fixture::start().await?;
    let router = f.router(true);
    f.event("before-start", "2026-02-10T09:59:59.999Z", fb(9.0))
        .await?;
    f.event("at-start", "2026-02-10T10:00:00.000Z", fb(1.0))
        .await?;
    f.event("inside", "2026-02-10T10:00:00.500Z", fb(2.0))
        .await?;
    f.event("at-end", "2026-02-10T10:00:01.000Z", fb(3.0))
        .await?;
    f.event("after-end", "2026-02-10T10:00:01.001Z", fb(4.0))
        .await?;
    let body = json!({"feedbackType":"judge","interval":"1m","aggregation":"sum","filters":{"timestamp":{"start":"2026-02-10T10:00:00Z","end":"2026-02-10T10:00:01Z","endExclusive":true}}});
    let result = timeseries(&router, body).await?;
    assert_eq!(
        result,
        json!({"series":[{"name":"judge","points":[
            {"timestamp":"2026-02-10T10:00:00.000Z","value":3}
        ]}]}),
        "at-start inclusive, inside inclusive, at-end exclusive"
    );
    let invalid = json!({"feedbackType":"judge","interval":"1h","aggregation":"sum","filters":{"timestamp":{"start":"2026-13-01"}}});
    let (status, result) = send(&router, Body::from(invalid.to_string()), None).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{result}");
    assert_eq!(
        result["issues"],
        json!([{"field":"filters.timestamp.start","message":"Invalid input: expected date, received Date"}])
    );
    let epoch_body = json!({"feedbackType":"judge","interval":"1m","aggregation":"sum","filters":{"timestamp":{"start":1770717600000i64,"end":1770717601000i64,"endExclusive":true}}});
    let result = timeseries(&router, epoch_body).await?;
    assert_eq!(
        result,
        json!({"series":[{"name":"judge","points":[
            {"timestamp":"2026-02-10T10:00:00.000Z","value":3}
        ]}]}),
        "epoch milliseconds coerce identically for both bounds"
    );
    let array_body = json!({"feedbackType":"judge","interval":"1m","aggregation":"sum","filters":{"timestamp":{"start":["2026-02-10T10:00:00Z"],"end":["2026-02-10T10:00:01Z"],"endExclusive":true}}});
    assert_eq!(timeseries(&router, array_body).await?, result);
    Ok(())
}

#[tokio::test]
async fn year_domain_failure_surfaces_shared_original_timestamp_message() -> TestResult<()> {
    let f = Fixture::start().await?;
    let router = f.router(true);
    let body = json!({"feedbackType":"judge","interval":"1h","aggregation":"sum","filters":{"timestamp":{"start":"0000-01-01T00:00:00Z"}}});
    let (status, result) = send(&router, Body::from(body.to_string()), None).await?;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{result}");
    assert_eq!(
        result,
        json!({"error":"date/time field value out of range: \"0000-01-01T00:00:00.000Z\""})
    );
    Ok(())
}

#[tokio::test]
async fn day_interval_buckets_at_utc_midnight() -> TestResult<()> {
    let f = Fixture::start().await?;
    let router = f.router(true);
    f.event("morning", "2026-02-10T02:00:00Z", fb(1.0)).await?;
    f.event("evening", "2026-02-10T22:00:00Z", fb(2.0)).await?;
    let result = timeseries(
        &router,
        json!({"feedbackType":"judge","interval":"1d","aggregation":"sum"}),
    )
    .await?;
    assert_eq!(
        result,
        json!({"series":[{"name":"judge","points":[
            {"timestamp":"2026-02-10T00:00:00.000Z","value":3}
        ]}]})
    );
    Ok(())
}

#[tokio::test]
async fn values_outside_float8_range_are_excluded_before_measure_cast() -> TestResult<()> {
    let f = Fixture::start().await?;
    let router = f.router(true);
    f.event("finite", "2026-02-10T10:00:00Z", fb(3.0)).await?;
    sqlx::query(
        "INSERT INTO scarlett_observability_events (kind,id,timestamp,payload,project_id) \
         SELECT 'feedback', id, '2026-02-10T10:00:00Z'::timestamptz, \
                jsonb_build_object('feedbackType','judge','value', value::numeric), \
                '00000000-0000-4000-8000-000000000001'::uuid \
         FROM (VALUES ('too-large-positive','1e400'), ('too-large-negative','-1e400')) AS oversized(id,value)",
    )
    .execute(&f.pool)
    .await?;
    let result = timeseries(
        &router,
        json!({"feedbackType":"judge","interval":"1h","aggregation":"sum"}),
    )
    .await?;
    assert_eq!(
        result,
        json!({"series":[{"name":"judge","points":[
            {"timestamp":"2026-02-10T10:00:00.000Z","value":3}
        ]}]})
    );
    Ok(())
}

#[tokio::test]
async fn nullable_string_feedback_is_excluded_by_measure_gate() -> TestResult<()> {
    let f = Fixture::start().await?;
    let router = f.router(true);
    f.event("numeric", "2026-02-10T10:00:00Z", fb(2.0)).await?;
    f.event("string-only", "2026-02-10T10:01:00Z", {
        let mut payload = fb(0.0);
        let object = payload.as_object_mut().ok_or("feedback payload missing")?;
        object.remove("value");
        object.insert("valueString".into(), json!("great"));
        payload
    })
    .await?;
    f.event("bool-value", "2026-02-10T10:02:00Z", {
        let mut payload = fb(0.0);
        payload["value"] = json!(true);
        payload
    })
    .await?;
    let result = timeseries(
        &router,
        json!({"feedbackType":"judge","interval":"1m","aggregation":"sum"}),
    )
    .await?;
    assert_eq!(
        result,
        json!({"series":[{"name":"judge","points":[
            {"timestamp":"2026-02-10T10:00:00.000Z","value":2}
        ]}]}),
        "only numeric value rows pass the measure gate"
    );
    Ok(())
}

#[tokio::test]
async fn tenant_baseline_scope_excludes_non_local_rows() -> TestResult<()> {
    let f = Fixture::start().await?;
    let router = f.router(true);
    f.event("local-org", "2026-02-10T10:00:00Z", fb(1.0))
        .await?;
    f.event("foreign-org", "2026-02-10T10:01:00Z", {
        let mut payload = fb(2.0);
        payload["organizationId"] = json!("other-org");
        payload
    })
    .await?;
    f.event("foreign-user", "2026-02-10T10:02:00Z", {
        let mut payload = fb(4.0);
        payload["userId"] = json!("other-user");
        payload
    })
    .await?;
    let result = timeseries(
        &router,
        json!({"feedbackType":"judge","interval":"1m","aggregation":"sum"}),
    )
    .await?;
    assert_eq!(
        result,
        json!({"series":[{"name":"judge","points":[
            {"timestamp":"2026-02-10T10:00:00.000Z","value":1}
        ]}]}),
        "only rows owned by the local user and organization pass the baseline scope"
    );
    Ok(())
}

#[tokio::test]
async fn multipart_timeseries_uses_last_field() -> TestResult<()> {
    let f = Fixture::start().await?;
    let router = f.router(true);
    f.event("row", "2026-02-10T10:00:00Z", fb(7.0)).await?;
    let raw = concat!(
        "--feedback-timeseries\r\nContent-Disposition: form-data; name=\"feedbackType\"\r\n\r\nother-judge\r\n",
        "--feedback-timeseries\r\nContent-Disposition: form-data; name=\"feedbackType\"\r\n\r\njudge\r\n",
        "--feedback-timeseries\r\nContent-Disposition: form-data; name=\"interval\"\r\n\r\n1h\r\n",
        "--feedback-timeseries\r\nContent-Disposition: form-data; name=\"aggregation\"\r\n\r\nsum\r\n",
        "--feedback-timeseries--\r\n"
    );
    let (status, result) = send_request(
        &router,
        PATH,
        "multipart/form-data; boundary=\"feedback-timeseries\"",
        Body::from(raw),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{result}");
    assert_eq!(
        result,
        json!({"series":[{"name":"judge","points":[
            {"timestamp":"2026-02-10T10:00:00.000Z","value":7}
        ]}]})
    );
    Ok(())
}

#[tokio::test]
async fn queued_timeseries_completes_when_database_lock_releases() -> TestResult<()> {
    let f = Fixture::start().await?;
    let _saturation = super::observability_score_aggregate_tests::DELIBERATE_ADMISSION_SATURATION
        .write()
        .await;
    let router = f.router_with_pool(true, f.pool.clone());
    let mut blocker = f.pool.begin().await?;
    let blocker_pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut *blocker)
        .await?;
    sqlx::query("LOCK TABLE scarlett_observability_events IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *blocker)
        .await?;
    let body = r#"{"feedbackType":"judge","interval":"1h","aggregation":"sum"}"#;
    let mut first = std::pin::pin!(send(&router, Body::from(body), None));
    let mut second = std::pin::pin!(send(&router, Body::from(body), None));
    tokio::select! {
        result = &mut first => return Err(format!("first timeseries finished before lock: {result:?}").into()),
        result = &mut second => return Err(format!("second timeseries finished before lock: {result:?}").into()),
        blocked = wait_for_feedback_block(&f.pool, blocker_pid, 2) => blocked?,
    }
    let mut third = std::pin::pin!(send(&router, Body::from(body), None));
    assert!(futures_util::poll!(&mut third).is_pending());
    blocker.rollback().await?;
    let (first, second, third) = tokio::try_join!(first, second, third)?;
    assert_eq!(third.0, StatusCode::OK, "{}", third.1);
    assert_eq!(first.0, StatusCode::OK, "{}", first.1);
    assert_eq!(second.0, StatusCode::OK, "{}", second.1);
    super::observability_analytics::assert_queued_admission_busy(
        &router,
        PATH,
        body,
        json!({"error":"Feedback time series is busy"}),
    )
    .await
}

#[tokio::test]
async fn cancelling_a_blocked_timeseries_leaves_shared_pool_usable() -> TestResult<()> {
    let f = Fixture::start().await?;
    let _saturation = super::observability_score_aggregate_tests::DELIBERATE_ADMISSION_SATURATION
        .write()
        .await;
    let pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(1)
        .connect(&f.db.url())
        .await?;
    let router = f.router_with_pool(true, pool.clone());
    let mut blocker = f.pool.begin().await?;
    let blocker_pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut *blocker)
        .await?;
    sqlx::query("LOCK TABLE scarlett_observability_events IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *blocker)
        .await?;
    let request = json!({"feedbackType":"judge","interval":"1h","aggregation":"sum"});
    {
        let mut pending = std::pin::pin!(timeseries(&router, request.clone()));
        tokio::select! {
            result = &mut pending => return Err(format!("timeseries finished before lock: {result:?}").into()),
            blocked = wait_for_feedback_block(&f.pool, blocker_pid, 1) => blocked?,
        }
    }
    blocker.rollback().await?;
    timeout(
        LIMIT,
        sqlx::query("CREATE TABLE feedback_timeseries_cancel_probe (value integer)").execute(&pool),
    )
    .await??;
    let visible: bool =
        sqlx::query_scalar("SELECT to_regclass('feedback_timeseries_cancel_probe') IS NOT NULL")
            .fetch_one(&f.pool)
            .await?;
    assert!(visible, "shared pool left a write in an open transaction");
    f.event("after-cancel", "2026-02-10T10:00:00Z", fb(2.0))
        .await?;
    assert_eq!(
        timeseries(&router, request).await?,
        json!({"series":[{"name":"judge","points":[
            {"timestamp":"2026-02-10T10:00:00.000Z","value":2}
        ]}]})
    );
    Ok(())
}
