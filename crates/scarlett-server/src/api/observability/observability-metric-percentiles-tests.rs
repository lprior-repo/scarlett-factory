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

const PATH: &str = "/api/observability/metrics/percentiles";
const LIMIT: Duration = Duration::from_secs(8);
type TestResult<T> = Result<T, Box<dyn Error>>;
static PERCENTILE_FIXTURE: Mutex<()> = Mutex::const_new(());

struct Fixture {
    db: ReplayDb,
    pool: PgPool,
    _isolated_admission: MutexGuard<'static, ()>,
}

impl Fixture {
    async fn start() -> TestResult<Self> {
        let _isolated_admission = PERCENTILE_FIXTURE.lock().await;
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

    async fn event(&self, kind: &str, id: &str, timestamp: &str, payload: Value) -> TestResult<()> {
        sqlx::query("INSERT INTO scarlett_observability_events (kind,id,timestamp,payload,project_id) VALUES ($1,$2,$3::text::timestamptz,$4,$5)")
            .bind(kind).bind(id).bind(timestamp).bind(payload)
            .bind(crate::units::observability_store::FIXTURE_PROJECT)
            .execute(&self.pool).await?;
        Ok(())
    }
}

async fn send(router: &Router, raw: Body, origin: Option<&str>) -> TestResult<(StatusCode, Value)> {
    send_request(router, PATH, "application/json", raw, origin).await
}

async fn send_request(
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

async fn percentiles(router: &Router, body: Value) -> TestResult<Value> {
    let (status, result) = send(router, Body::from(body.to_string()), None).await?;
    assert_eq!(status, StatusCode::OK, "{body} -> {result}");
    Ok(result)
}

fn metric(value: Value) -> Value {
    json!({"name":"judge","executionSource":"offline","value":value})
}

fn request(percentiles: Value, interval: Value) -> Value {
    json!({"name":"judge","percentiles":percentiles,"interval":interval})
}

async fn wait_for_metric_block(
    pool: &PgPool,
    blocker_pid: i32,
    min_blocked: i64,
) -> TestResult<()> {
    timeout(Duration::from_secs(3), async {
        loop {
            let blocked: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM pg_stat_activity WHERE $1 = ANY(pg_blocking_pids(pid)) AND query LIKE '%scarlett_observability_events%'",
            ).bind(blocker_pid).fetch_one(pool).await?;
            if blocked >= min_blocked {
                break Ok::<(), sqlx::Error>(());
            }
            tokio::task::yield_now().await;
        }
    }).await??;
    Ok(())
}

#[tokio::test]
async fn percentile_series_preserve_input_order_bucket_order_and_integral_serialization()
-> TestResult<()> {
    let f = Fixture::start().await?;
    let router = f.router(true);
    for (id, timestamp, value) in [
        ("a", "2026-02-10T10:00:00Z", 1.0),
        ("b", "2026-02-10T10:30:00Z", 2.0),
        ("c", "2026-02-10T11:10:00Z", 3.0),
        ("d", "2026-02-10T11:50:00Z", 4.0),
    ] {
        f.event("metric", id, timestamp, metric(json!(value)))
            .await?;
    }
    let result = percentiles(&router, request(json!([0.5, 0, 1]), json!("1h"))).await?;
    assert_eq!(
        result,
        json!({"series":[
            {"percentile":0.5,"points":[
                {"timestamp":"2026-02-10T10:00:00.000Z","value":1.5},
                {"timestamp":"2026-02-10T11:00:00.000Z","value":3.5}
            ]},
            {"percentile":0,"points":[
                {"timestamp":"2026-02-10T10:00:00.000Z","value":1},
                {"timestamp":"2026-02-10T11:00:00.000Z","value":3}
            ]},
            {"percentile":1,"points":[
                {"timestamp":"2026-02-10T10:00:00.000Z","value":2},
                {"timestamp":"2026-02-10T11:00:00.000Z","value":4}
            ]}
        ]})
    );
    Ok(())
}

#[tokio::test]
async fn empty_matching_set_yields_one_empty_points_series_per_percentile() -> TestResult<()> {
    let f = Fixture::start().await?;
    let router = f.router(true);
    let mut other = metric(json!(9.0));
    other["name"] = json!("different");
    f.event("metric", "other", "2026-02-10T10:00:00Z", other)
        .await?;
    let result = percentiles(&router, request(json!([0.5, 1]), json!("1d"))).await?;
    assert_eq!(
        result,
        json!({"series":[
            {"percentile":0.5,"points":[]},
            {"percentile":1,"points":[]}
        ]})
    );
    Ok(())
}

#[tokio::test]
async fn validation_issues_follow_zod_shape_order_and_percentile_bounds() -> TestResult<()> {
    let f = Fixture::start().await?;
    let router = f.router(true);
    let (status, result) = send(&router, Body::from("{}"), None).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{result}");
    assert_eq!(
        result,
        json!({"error":"Invalid request body","issues":[
            {"field":"name","message":"Invalid input: expected string, received undefined"},
            {"field":"percentiles","message":"Invalid input: expected array, received undefined"},
            {"field":"interval","message":"Invalid option: expected one of \"1m\"|\"5m\"|\"15m\"|\"1h\"|\"1d\""}
        ]})
    );
    let cases: Vec<(Value, Value)> = vec![
        (
            json!({"name":"judge","percentiles":[],"interval":"1h"}),
            json!({"field":"percentiles","message":"Too small: expected array to have >=1 items"}),
        ),
        (
            json!({"name":"judge","percentiles":[0.5,2],"interval":"1h"}),
            json!({"field":"percentiles.1","message":"Too big: expected number to be <=1"}),
        ),
        (
            json!({"name":"judge","percentiles":[-0.1],"interval":"1h"}),
            json!({"field":"percentiles.0","message":"Too small: expected number to be >=0"}),
        ),
        (
            json!({"name":"judge","percentiles":["x"],"interval":"1h"}),
            json!({"field":"percentiles.0","message":"Invalid input: expected number, received string"}),
        ),
        (
            json!({"name":3,"percentiles":[0.5],"interval":"1h"}),
            json!({"field":"name","message":"Invalid input: expected string, received number"}),
        ),
        (
            json!({"name":"judge","percentiles":0.5,"interval":"1h"}),
            json!({"field":"percentiles","message":"Invalid input: expected array, received number"}),
        ),
        (
            json!({"name":"judge","percentiles":[0.5],"interval":"1w"}),
            json!({"field":"interval","message":"Invalid option: expected one of \"1m\"|\"5m\"|\"15m\"|\"1h\"|\"1d\""}),
        ),
        (
            json!({"name":"judge","percentiles":[0.5],"interval":7}),
            json!({"field":"interval","message":"Invalid option: expected one of \"1m\"|\"5m\"|\"15m\"|\"1h\"|\"1d\""}),
        ),
        (
            json!({"name":"judge","percentiles":[0.5],"interval":"1h","filters":"str"}),
            json!({"field":"filters","message":"Invalid input: expected object, received string"}),
        ),
        (
            json!({"name":"judge","percentiles":[0.5],"interval":"1h","filters":{"timestamp":{"start":8_640_000_000_000_001_i64}}}),
            json!({"field":"filters.timestamp.start","message":"Invalid input: expected date, received Date"}),
        ),
        (
            json!({"name":"judge","percentiles":[0.5],"interval":"1h","filters":{"timestamp":{"start":{"toString":"x"}}}}),
            json!({"field":"filters.timestamp.start","message":"Invalid input: expected date, received object"}),
        ),
        (
            json!({"name":"judge","percentiles":[0.5],"interval":"1h","filters":{"timestamp":{"start":{}}}}),
            json!({"field":"filters.timestamp.start","message":"Invalid input: expected date, received Date"}),
        ),
        (
            json!({"name":"judge","percentiles":[0.5],"interval":"1h","filters":{"timestamp":{"start":[{"toString":"x"}]}}}),
            json!({"field":"filters.timestamp.start","message":"Invalid input: expected date, received array"}),
        ),
        (
            json!({"name":"judge","percentiles":[0.5],"interval":"1h","filters":{"traceIds":[]}}),
            json!({"field":"filters.traceIds","message":"Too small: expected array to have >=1 items"}),
        ),
        (
            json!({"name":"judge","percentiles":[0.5],"interval":"1h","filters":{"name":5}}),
            json!({"field":"filters.name","message":"Invalid input: expected array, received number"}),
        ),
        (
            json!({"name":"judge","percentiles":[0.5],"interval":"1h","filters":{"labels":{"team":5}}}),
            json!({"field":"filters.labels.team","message":"Invalid input: expected string, received number"}),
        ),
    ];
    for (body, expected) in cases {
        let (status, result) = send(&router, Body::from(body.to_string()), None).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body} -> {result}");
        assert_eq!(result["issues"][0], expected, "{body}");
    }
    Ok(())
}

#[tokio::test]
async fn body_validation_runs_before_storage_and_disabling_does_not_fake_success() -> TestResult<()>
{
    let f = Fixture::start().await?;
    let router = f.router(false);
    for body in [
        "",
        "{",
        "[]",
        "{}",
        r#"{"name":3,"percentiles":[0.5],"interval":"1h"}"#,
        r#"{"name":"judge","percentiles":[2],"interval":"1h"}"#,
        r#"{"name":"judge","percentiles":[0.5],"interval":"1h","filters":{"timestamp":{"start":8640000000000001}}}"#,
    ] {
        let (status, result) = send(&router, Body::from(body), None).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body} -> {result}");
        assert_eq!(result["error"], "Invalid request body");
    }
    let valid = r#"{"name":"judge","percentiles":[0.5],"interval":"1h"}"#;
    let (status, result) = send(&router, Body::from(valid), None).await?;
    assert_eq!(status, StatusCode::NOT_IMPLEMENTED, "{result}");
    assert_eq!(
        result["error"],
        "Observability storage domain is not available"
    );
    let (status, result) = send(&router, Body::from(vec![b' '; 262_145]), None).await?;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE, "{result}");
    let (status, result) = send(
        &f.router(true),
        Body::from(valid),
        Some("https://foreign.invalid"),
    )
    .await?;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "{result}");
    assert_eq!(result, json!({"error":"Authentication required."}));
    Ok(())
}

#[tokio::test]
async fn filters_scope_percentiles_to_provider_model_cost_unit_labels_tags_and_name()
-> TestResult<()> {
    let f = Fixture::start().await?;
    let router = f.router(true);
    let base = json!({"executionSource":"offline","tags":["release","review"]});
    let rows = [
        (
            "a",
            "2026-02-10T10:00:00Z",
            2.0,
            json!({"provider":"openai","model":"gpt","costUnit":"usd","labels":{"team":"core"}}),
            json!("judge"),
        ),
        (
            "b",
            "2026-02-10T10:30:00Z",
            4.0,
            json!({"provider":"anthropic","model":"claude","costUnit":"eur","labels":{"team":"core"}}),
            json!("judge"),
        ),
        (
            "c",
            "2026-02-10T10:15:00Z",
            100.0,
            json!({"provider":"openai","model":"gpt","costUnit":"usd","labels":{"team":"edge"}}),
            json!("judge"),
        ),
        (
            "d",
            "2026-02-10T10:20:00Z",
            100.0,
            json!({"provider":"openai","model":"gpt","costUnit":"usd","labels":{"team":"core"}}),
            json!("other-judge"),
        ),
    ];
    for (id, timestamp, value, scope, name) in rows {
        let mut payload = base.clone();
        payload["provider"] = scope["provider"].clone();
        payload["model"] = scope["model"].clone();
        payload["costUnit"] = scope["costUnit"].clone();
        payload["labels"] = scope["labels"].clone();
        payload["name"] = name;
        payload["value"] = json!(value);
        f.event("metric", id, timestamp, payload).await?;
    }
    let result = percentiles(
        &router,
        json!({"name":"judge","percentiles":[0,0.5,1],"interval":"1h","filters":{
            "provider":"openai","model":"gpt","costUnit":"usd","tags":["release","review"],"labels":{"team":"core"}
        }}),
    )
    .await?;
    assert_eq!(
        result,
        json!({"series":[
            {"percentile":0,"points":[{"timestamp":"2026-02-10T10:00:00.000Z","value":2}]},
            {"percentile":0.5,"points":[{"timestamp":"2026-02-10T10:00:00.000Z","value":2}]},
            {"percentile":1,"points":[{"timestamp":"2026-02-10T10:00:00.000Z","value":2}]}
        ]})
    );
    let result = percentiles(
        &router,
        json!({"name":"judge","percentiles":[1],"interval":"1h","filters":{
            "provider":"openai","model":"gpt","costUnit":"usd","tags":["release","review"],"labels":{"team":"edge"}
        }}),
    )
    .await?;
    assert_eq!(
        result,
        json!({"series":[
            {"percentile":1,"points":[{"timestamp":"2026-02-10T10:00:00.000Z","value":100}]}
        ]})
    );
    Ok(())
}

#[tokio::test]
async fn trace_and_experiment_ids_filter_rows_by_identity() -> TestResult<()> {
    let f = Fixture::start().await?;
    let router = f.router(true);
    for (id, trace_id, experiment_id, value) in [
        ("t1", "trace-1", "exp-1", 2.0),
        ("t2", "trace-2", "exp-2", 4.0),
    ] {
        let mut payload = metric(json!(value));
        payload["traceId"] = json!(trace_id);
        payload["experimentId"] = json!(experiment_id);
        f.event("metric", id, "2026-02-10T10:00:00Z", payload)
            .await?;
    }
    let series = |value: Value| json!({"series":[{"percentile":1,"points":[{"timestamp":"2026-02-10T10:00:00.000Z","value":value}]}]});
    let result = percentiles(
        &router,
        json!({"name":"judge","percentiles":[1],"interval":"1h","filters":{"traceIds":["trace-1"]}}),
    )
    .await?;
    assert_eq!(result, series(json!(2)));
    let result = percentiles(
        &router,
        json!({"name":"judge","percentiles":[1],"interval":"1h","filters":{"experimentIds":["exp-2"]}}),
    )
    .await?;
    assert_eq!(result, series(json!(4)));
    let result = percentiles(
        &router,
        json!({"name":"judge","percentiles":[1],"interval":"1h","filters":{"traceIds":["trace-1","trace-2"],"experimentIds":["exp-2"]}}),
    )
    .await?;
    assert_eq!(result, series(json!(4)));
    Ok(())
}

#[tokio::test]
async fn percentile_uses_postgres_metric_value_type_and_defaults_null_only_bucket() -> TestResult<()>
{
    let f = Fixture::start().await?;
    let router = f.router(true);
    for (id, timestamp, value) in [
        ("n1", "2026-02-10T10:00:00Z", json!(null)),
        ("n2", "2026-02-10T10:10:00Z", json!("5")),
        ("n3", "2026-02-10T10:20:00Z", json!(4.0)),
        ("n4", "2026-02-10T10:30:00Z", json!(1.0)),
        // Numeric strings are accepted, but booleans are not measurements.
        ("n6", "2026-02-10T10:40:00Z", json!(true)),
        ("n5", "2026-02-10T11:00:00Z", json!(null)),
    ] {
        f.event("metric", id, timestamp, metric(value)).await?;
    }
    let result = percentiles(&router, request(json!([0, 0.5, 1]), json!("1h"))).await?;
    assert_eq!(
        result,
        json!({"series":[
            {"percentile":0,"points":[
                {"timestamp":"2026-02-10T10:00:00.000Z","value":1},
                {"timestamp":"2026-02-10T11:00:00.000Z","value":0}
            ]},
            {"percentile":0.5,"points":[
                {"timestamp":"2026-02-10T10:00:00.000Z","value":4},
                {"timestamp":"2026-02-10T11:00:00.000Z","value":0}
            ]},
            {"percentile":1,"points":[
                {"timestamp":"2026-02-10T10:00:00.000Z","value":5},
                {"timestamp":"2026-02-10T11:00:00.000Z","value":0}
            ]}
        ]})
    );
    Ok(())
}

#[tokio::test]
async fn duplicate_percentile_inputs_keep_input_order_and_both_entries() -> TestResult<()> {
    let f = Fixture::start().await?;
    let router = f.router(true);
    f.event("metric", "a", "2026-02-10T10:00:00Z", metric(json!(1.0)))
        .await?;
    f.event("metric", "b", "2026-02-10T10:30:00Z", metric(json!(3.0)))
        .await?;
    let result = percentiles(&router, request(json!([0.5, 0.25, 0.5]), json!("1h"))).await?;
    assert_eq!(
        result,
        json!({"series":[
            {"percentile":0.5,"points":[{"timestamp":"2026-02-10T10:00:00.000Z","value":2}]},
            {"percentile":0.25,"points":[{"timestamp":"2026-02-10T10:00:00.000Z","value":1.5}]},
            {"percentile":0.5,"points":[{"timestamp":"2026-02-10T10:00:00.000Z","value":2}]}
        ]})
    );
    Ok(())
}

#[tokio::test]
async fn resource_rejection_fails_explicitly_when_buckets_times_percentiles_exceed_budget()
-> TestResult<()> {
    let f = Fixture::start().await?;
    let router = f.router(true);
    for index in 0..29 {
        let hour = index % 24;
        let day = 10 + index / 24;
        f.event(
            "metric",
            &format!("b{index}"),
            &format!("2026-02-{day:02}T{hour:02}:00:00Z"),
            metric(json!(index as f64 + 1.0)),
        )
        .await?;
    }
    let body = json!({"name":"judge","percentiles":vec![0.5; 4096],"interval":"1h"});
    let (status, result) = send(&router, Body::from(body.to_string()), None).await?;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{result}");
    assert_eq!(
        result,
        json!({"error":"Metric percentiles result exceeds the response budget"})
    );
    Ok(())
}

#[tokio::test]
async fn queued_percentiles_complete_when_database_lock_releases() -> TestResult<()> {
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
    let body = r#"{"name":"judge","percentiles":[0.5],"interval":"1h"}"#;
    let mut first = std::pin::pin!(send(&router, Body::from(body), None));
    let mut second = std::pin::pin!(send(&router, Body::from(body), None));
    tokio::select! {
        result = &mut first => return Err(format!("first percentile finished before lock: {result:?}").into()),
        result = &mut second => return Err(format!("second percentile finished before lock: {result:?}").into()),
        blocked = wait_for_metric_block(&f.pool, blocker_pid, 2) => blocked?,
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
        json!({"error":"Metric percentiles is busy"}),
    )
    .await
}

#[tokio::test]
async fn cancelling_a_blocked_percentile_leaves_shared_pool_usable() -> TestResult<()> {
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
    let request = json!({"name":"judge","percentiles":[0.5],"interval":"1h"});
    {
        let mut pending = std::pin::pin!(percentiles(&router, request.clone()));
        tokio::select! {
            result = &mut pending => return Err(format!("percentile finished before lock: {result:?}").into()),
            blocked = wait_for_metric_block(&f.pool, blocker_pid, 1) => blocked?,
        }
    }
    blocker.rollback().await?;
    timeout(
        LIMIT,
        sqlx::query("CREATE TABLE metric_percentile_cancel_probe (value integer)").execute(&pool),
    )
    .await??;
    let visible: bool =
        sqlx::query_scalar("SELECT to_regclass('metric_percentile_cancel_probe') IS NOT NULL")
            .fetch_one(&f.pool)
            .await?;
    assert!(visible, "shared pool left a write in an open transaction");
    f.event(
        "metric",
        "after-cancel",
        "2026-02-10T10:00:00Z",
        metric(json!(2.0)),
    )
    .await?;
    assert_eq!(
        percentiles(&router, request).await?,
        json!({"series":[{"percentile":0.5,"points":[{"timestamp":"2026-02-10T10:00:00.000Z","value":2}]}]})
    );
    Ok(())
}

#[tokio::test]
async fn percentile_count_cap_is_a_resource_failure_after_valid_schema() -> TestResult<()> {
    let f = Fixture::start().await?;
    let router = f.router(true);
    let body = json!({"name":"judge","percentiles":vec![0.5; 4097],"interval":"1h"});
    let (status, result) = send(&router, Body::from(body.to_string()), None).await?;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{result}");
    assert_eq!(
        result,
        json!({"error":"Metric percentiles resource limit exceeded: too many percentiles"})
    );
    let body = json!({"name":"judge","percentiles":vec![0.5; 4096],"interval":"1h"});
    let request = Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method(Method::POST)
        .uri(PATH)
        .header("origin", "http://localhost")
        .header(header::HOST, "localhost")
        .header("x-scarlett-project", "00000000-0000-4000-8000-000000000001")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(body.to_string()))?;
    let response = timeout(LIMIT, router.oneshot(request)).await??;
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = timeout(LIMIT, to_bytes(response.into_body(), 1024 * 1024)).await??;
    let result: Value = serde_json::from_slice(&bytes)?;
    assert_eq!(result["series"].as_array().map(Vec::len), Some(4096));
    assert_eq!(result["series"][0]["points"], json!([]));
    Ok(())
}

#[tokio::test]
async fn older_source_rows_match_through_the_coalesced_projection() -> TestResult<()> {
    let f = Fixture::start().await?;
    let router = f.router(true);
    f.event(
        "metric",
        "legacy-exec",
        "2026-02-10T10:00:00Z",
        json!({"name":"judge","source":"review","value":2.0}),
    )
    .await?;
    f.event(
        "metric",
        "legacy-score",
        "2026-02-10T10:05:00Z",
        json!({"name":"judge","source":"offline","value":4.0}),
    )
    .await?;
    f.event(
        "metric",
        "explicit",
        "2026-02-10T10:10:00Z",
        json!({"name":"judge","source":"reviewed","executionSource":"other","value":6.0}),
    )
    .await?;
    let series = |value: Value| json!({"series":[{"percentile":1,"points":[{"timestamp":"2026-02-10T00:00:00.000Z","value":value}]}]});
    let result = percentiles(
        &router,
        json!({"name":"judge","percentiles":[1],"interval":"1d","filters":{"executionSource":"review"}}),
    )
    .await?;
    assert_eq!(result, series(json!(2)));
    let result = percentiles(
        &router,
        json!({"name":"judge","percentiles":[1],"interval":"1d","filters":{"source":"offline"}}),
    )
    .await?;
    assert_eq!(result, series(json!(4)));
    let result = percentiles(
        &router,
        json!({"name":"judge","percentiles":[1],"interval":"1d","filters":{"executionSource":"other"}}),
    )
    .await?;
    assert_eq!(result, series(json!(6)));
    Ok(())
}

#[tokio::test]
async fn raw_timestamp_bounds_use_pinned_operators_at_sub_millisecond_precision() -> TestResult<()>
{
    let f = Fixture::start().await?;
    let router = f.router(true);
    for (id, timestamp, value) in [
        ("exact", "2026-02-10T12:00:00.123000Z", 1.0),
        ("sub", "2026-02-10T12:00:00.123999Z", 2.0),
        ("above", "2026-02-10T12:00:00.124000Z", 3.0),
    ] {
        f.event("metric", id, timestamp, metric(json!(value)))
            .await?;
    }
    let bounds = |start: Value, end: Value, start_exclusive: bool, end_exclusive: bool| {
        json!({"name":"judge","percentiles":[0.5,1],"interval":"1d","filters":{
            "timestamp":{"start":start,"end":end,"startExclusive":start_exclusive,"endExclusive":end_exclusive}
        }})
    };
    let bucket = "2026-02-10T00:00:00.000Z";
    let series = |p50: Value, p100: Value| {
        json!({"series":[
            {"percentile":0.5,"points":[{"timestamp":bucket,"value":p50}]},
            {"percentile":1,"points":[{"timestamp":bucket,"value":p100}]}
        ]})
    };
    let result = percentiles(
        &router,
        bounds(
            json!("2026-02-10T12:00:00.123000Z"),
            json!("2026-02-10T12:00:00.123000Z"),
            false,
            false,
        ),
    )
    .await?;
    assert_eq!(result, series(json!(1), json!(1)));
    let result = percentiles(
        &router,
        bounds(
            json!("2026-02-10T12:00:00.123000Z"),
            json!("2026-02-10T12:00:00.123999Z"),
            false,
            false,
        ),
    )
    .await?;
    assert_eq!(result, series(json!(1), json!(1)));
    let result = percentiles(
        &router,
        bounds(
            json!("2026-02-10T12:00:00.123000Z"),
            json!("2026-02-10T12:00:00.124000Z"),
            false,
            false,
        ),
    )
    .await?;
    assert_eq!(result, series(json!(2), json!(3)));
    let result = percentiles(
        &router,
        bounds(
            json!("2026-02-10T12:00:00.123000Z"),
            json!("2026-02-10T12:00:00.124000Z"),
            true,
            false,
        ),
    )
    .await?;
    assert_eq!(result, series(json!(2.5), json!(3)));
    let result = percentiles(
        &router,
        bounds(
            json!("2026-02-10T12:00:00.123000Z"),
            json!("2026-02-10T12:00:00.124000Z"),
            false,
            true,
        ),
    )
    .await?;
    assert_eq!(result, series(json!(1.5), json!(2)));
    let result = percentiles(
        &router,
        bounds(
            json!("2026-02-10T12:00:00.123999Z"),
            json!("2026-02-10T12:00:00.124001Z"),
            true,
            false,
        ),
    )
    .await?;
    assert_eq!(result, series(json!(2.5), json!(3)));
    Ok(())
}

#[tokio::test]
async fn year_domain_bounds_surface_the_shared_public_message() -> TestResult<()> {
    let f = Fixture::start().await?;
    let router = f.router(true);
    f.event("metric", "row", "2026-02-10T10:00:00Z", metric(json!(2.0)))
        .await?;
    let cases = [
        (
            json!({"name":"judge","percentiles":[1],"interval":"1d","filters":{"timestamp":{"start":"+010000-01-01T00:00:00.000Z"}}}),
            json!({"error":"time zone displacement out of range: \"+010000-01-01T00:00:00.000Z\""}),
        ),
        (
            json!({"name":"judge","percentiles":[1],"interval":"1d","filters":{"timestamp":{"start":"-000015-01-01T00:00:00.000Z"}}}),
            json!({"error":"invalid input syntax for type timestamp with time zone: \"-000015-01-01T00:00:00.000Z\""}),
        ),
        (
            json!({"name":"judge","percentiles":[1],"interval":"1d","filters":{"timestamp":{"end":"+275760-09-13T00:00:00.000Z"}}}),
            json!({"error":"time zone displacement out of range: \"+275760-09-13T00:00:00.000Z\""}),
        ),
        (
            json!({"name":"judge","percentiles":[1],"interval":"1d","filters":{"timestamp":{"end":"-010000-01-01T00:00:00.000Z","endExclusive":true}}}),
            json!({"error":"time zone displacement out of range: \"-010000-01-01T00:00:00.000Z\""}),
        ),
    ];
    for (body, expected) in cases {
        let (status, result) = send(&router, Body::from(body.to_string()), None).await?;
        assert_eq!(
            status,
            StatusCode::INTERNAL_SERVER_ERROR,
            "{body} -> {result}"
        );
        assert_eq!(result, expected, "{body}");
    }
    Ok(())
}

#[tokio::test]
async fn labels_containment_matches_normalized_storage_and_exact_pairs() -> TestResult<()> {
    let f = Fixture::start().await?;
    let router = f.router(true);
    f.event(
        "metric",
        "superset",
        "2026-02-10T10:00:00Z",
        json!({"name":"judge","value":2.0,"labels":{"team":"core","tier":"gold"}}),
    )
    .await?;
    f.event(
        "metric",
        "mismatch",
        "2026-02-10T10:10:00Z",
        json!({"name":"judge","value":4.0,"labels":{"team":"core2"}}),
    )
    .await?;
    f.event(
        "metric",
        "untrimmed",
        "2026-02-10T10:20:00Z",
        json!({"name":"judge","value":6.0,"labels":{" team ":"core"}}),
    )
    .await?;
    let result = percentiles(
        &router,
        json!({"name":"judge","percentiles":[0,0.5,1],"interval":"1h","filters":{"labels":{"team":"core"}}}),
    )
    .await?;
    assert_eq!(
        result,
        json!({"series":[
            {"percentile":0,"points":[{"timestamp":"2026-02-10T10:00:00.000Z","value":2}]},
            {"percentile":0.5,"points":[{"timestamp":"2026-02-10T10:00:00.000Z","value":4}]},
            {"percentile":1,"points":[{"timestamp":"2026-02-10T10:00:00.000Z","value":6}]}
        ]})
    );
    Ok(())
}

#[tokio::test]
async fn top_level_name_and_filters_name_intersect() -> TestResult<()> {
    let f = Fixture::start().await?;
    let router = f.router(true);
    f.event(
        "metric",
        "judge-row",
        "2026-02-10T10:00:00Z",
        metric(json!(2.0)),
    )
    .await?;
    f.event(
        "metric",
        "other-row",
        "2026-02-10T10:00:00Z",
        json!({"name":"other-judge","executionSource":"offline","value":4.0}),
    )
    .await?;
    let series = |value: Value| json!({"series":[{"percentile":1,"points":[{"timestamp":"2026-02-10T10:00:00.000Z","value":value}]}]});
    let result = percentiles(
        &router,
        json!({"name":"judge","percentiles":[1],"interval":"1h","filters":{"name":["judge","other-judge"]}}),
    )
    .await?;
    assert_eq!(result, series(json!(2)));
    let result = percentiles(
        &router,
        json!({"name":"judge","percentiles":[1],"interval":"1h","filters":{"name":["other-judge"]}}),
    )
    .await?;
    assert_eq!(result, json!({"series":[{"percentile":1,"points":[]}]}));
    let result = percentiles(
        &router,
        json!({"name":"other-judge","percentiles":[1],"interval":"1h","filters":{"name":["other-judge"]}}),
    )
    .await?;
    assert_eq!(result, series(json!(4)));
    Ok(())
}

#[tokio::test]
async fn query_string_is_inert_and_body_wins_for_metric_percentiles() -> TestResult<()> {
    let f = Fixture::start().await?;
    let router = f.router(true);
    f.event(
        "metric",
        "today",
        "2026-02-10T10:00:00Z",
        metric(json!(2.0)),
    )
    .await?;
    f.event(
        "metric",
        "other-name",
        "2026-02-10T10:00:00Z",
        json!({"name":"other-judge","executionSource":"offline","value":4.0}),
    )
    .await?;
    f.event(
        "metric",
        "earlier",
        "2026-02-09T10:00:00Z",
        metric(json!(9.0)),
    )
    .await?;
    let path =
        format!("{PATH}?name=other-judge&interval=5m&filters=%7B%22name%22%3A%22other-judge%22%7D");
    let (status, result) = send_request(
        &router,
        &path,
        "application/json",
        Body::from(r#"{"name":"judge","percentiles":[1],"interval":"1h"}"#),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{result}");
    assert_eq!(
        result,
        json!({"series":[{"percentile":1,"points":[
            {"timestamp":"2026-02-09T10:00:00.000Z","value":9},
            {"timestamp":"2026-02-10T10:00:00.000Z","value":2}
        ]}]})
    );
    Ok(())
}

#[tokio::test]
async fn multipart_percentile_uses_last_field_and_decodes_json_filters() -> TestResult<()> {
    let f = Fixture::start().await?;
    let router = f.router(true);
    f.event(
        "metric",
        "selected",
        "2026-02-10T10:00:00Z",
        metric(json!(2.0)),
    )
    .await?;
    f.event(
        "metric",
        "outside",
        "2026-02-09T10:00:00Z",
        metric(json!(9.0)),
    )
    .await?;
    let raw = concat!(
        "--metric-percentiles\r\nContent-Disposition: form-data; name=\"name\"\r\n\r\nother\r\n",
        "--metric-percentiles\r\nContent-Disposition: form-data; name=\"name\"\r\n\r\njudge\r\n",
        "--metric-percentiles\r\nContent-Disposition: form-data; name=\"percentiles\"\r\n\r\n[1]\r\n",
        "--metric-percentiles\r\nContent-Disposition: form-data; name=\"interval\"\r\n\r\n1h\r\n",
        "--metric-percentiles\r\nContent-Disposition: form-data; name=\"filters\"\r\n\r\n",
        "{\"timestamp\":{\"start\":\"2026-02-10T00:00:00Z\"}}\r\n--metric-percentiles--\r\n"
    );
    let (status, result) = send_request(
        &router,
        PATH,
        "multipart/form-data; boundary=\"metric-percentiles\"",
        Body::from(raw),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{result}");
    assert_eq!(
        result,
        json!({"series":[{"percentile":1,"points":[{"timestamp":"2026-02-10T10:00:00.000Z","value":2}]}]})
    );
    Ok(())
}
