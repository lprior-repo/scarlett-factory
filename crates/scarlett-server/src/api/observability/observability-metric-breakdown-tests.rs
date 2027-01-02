use std::{error::Error, sync::LazyLock, time::Duration};

use axum::{
    Extension, Router,
    body::{Body, to_bytes},
    http::{Method, Request, StatusCode, header},
};
use replay_db_rs::{ReplayDb, ToolPaths};
use serde_json::{Value, json};
use sqlx::PgPool;
use tokio::time::timeout;
use tower::ServiceExt as _;

const PATH: &str = "/api/observability/metrics/breakdown";
const LIMIT: Duration = Duration::from_secs(8);
type TestResult<T> = Result<T, Box<dyn Error>>;

static SERIAL: LazyLock<tokio::sync::Mutex<()>> = LazyLock::new(|| tokio::sync::Mutex::new(()));

struct Fixture {
    db: ReplayDb,
    pool: PgPool,
}

impl Fixture {
    async fn start() -> TestResult<Self> {
        let db = ReplayDb::start(ToolPaths::from_path()?).await?;
        let pool = PgPool::connect(&db.url()).await?;
        crate::fresh_schema::ensure_public_schema(&mut *pool.acquire().await?).await?;
        crate::units::observability_store::install_for_test(&pool).await?;
        Ok(Self { db, pool })
    }

    fn router(&self) -> Router {
        let storage = crate::units::agent_controller::test_support::storage_at(&self.db.url());
        crate::units::test_app(storage).layer(Extension(
            crate::units::observability_store::LocalObservabilityForTest,
        ))
    }

    async fn event(&self, id: &str, timestamp: &str, payload: Value) -> TestResult<()> {
        sqlx::query("INSERT INTO scarlett_observability_events (kind,id,timestamp,payload,project_id) VALUES ($1,$2,$3::text::timestamptz,$4,$5)")
            .bind("metric").bind(id).bind(timestamp).bind(payload)
            .bind(crate::units::observability_store::FIXTURE_PROJECT)
            .execute(&self.pool).await?;
        Ok(())
    }
}

async fn send(router: &Router, raw: Body) -> TestResult<(StatusCode, Value)> {
    let request = Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method(Method::POST)
        .uri(PATH)
        .header("origin", "http://localhost")
        .header(header::HOST, "localhost")
        .header("x-scarlett-project", "00000000-0000-4000-8000-000000000001")
        .header(header::CONTENT_TYPE, "application/json")
        .body(raw)?;
    let response = timeout(LIMIT, router.clone().oneshot(request)).await??;
    let status = response.status();
    let bytes = timeout(LIMIT, to_bytes(response.into_body(), 64 * 1024)).await??;
    let value = serde_json::from_slice(&bytes)
        .map_err(|err| format!("{status}: {err}: {}", String::from_utf8_lossy(&bytes)))?;
    Ok((status, value))
}

async fn breakdown(router: &Router, query: Value) -> TestResult<Value> {
    let (status, result) = send(router, Body::from(query.to_string())).await?;
    assert_eq!(status, StatusCode::OK, "{query} -> {result}");
    Ok(result)
}

async fn failure(router: &Router, query: Value) -> TestResult<Value> {
    let (status, result) = send(router, Body::from(query.to_string())).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{query} -> {result}");
    Ok(result)
}

fn metric(value: f64, timestamp: &str) -> Value {
    json!({"metricId":"m","name":"latency","value":value,"timestamp":timestamp})
}

fn group(result: &Value, index: usize) -> &Value {
    let groups = result["groups"]
        .as_array()
        .unwrap_or_else(|| panic!("missing groups in {result}"));
    groups
        .get(index)
        .unwrap_or_else(|| panic!("missing group {index} in {result}"))
}

#[tokio::test]
async fn typed_name_grouping_sums_values_and_reports_the_cost_summary() -> TestResult<()> {
    let _serial = SERIAL.lock().await;
    let f = Fixture::start().await?;
    let router = f.router();
    let time = "2026-02-10T12:00:00Z";
    let mut first = metric(5.0, time);
    first["estimatedCost"] = json!(0.5);
    first["costUnit"] = json!("USD");
    f.event("latency-1", time, first).await?;
    let mut second = metric(3.0, time);
    second["estimatedCost"] = json!(0.25);
    second["costUnit"] = json!("USD");
    f.event("latency-2", time, second).await?;
    let mut third = metric(7.0, time);
    third["name"] = json!("inference");
    third["estimatedCost"] = json!(0.125);
    third["costUnit"] = json!("EUR");
    f.event("inference-1", time, third).await?;
    let mut bare = metric(1.0, time);
    bare["name"] = json!("latency");
    f.event("latency-bare", time, bare).await?;

    let result = breakdown(
        &router,
        json!({"name":["latency","inference"],"groupBy":["name"],"aggregation":"sum"}),
    )
    .await?;
    assert_eq!(result["groups"].as_array().map(|a| a.len()), Some(2));
    assert_eq!(group(&result, 0)["dimensions"], json!({"name":"latency"}));
    assert_eq!(group(&result, 0)["value"], json!(9));
    assert_eq!(group(&result, 0)["estimatedCost"], json!(0.75));
    assert_eq!(group(&result, 0)["costUnit"], json!("USD"));
    assert_eq!(group(&result, 1)["dimensions"], json!({"name":"inference"}));
    assert_eq!(group(&result, 1)["value"], json!(7));
    assert_eq!(group(&result, 1)["estimatedCost"], json!(0.125));
    assert_eq!(group(&result, 1)["costUnit"], json!("EUR"));
    Ok(())
}

#[tokio::test]
async fn metric_ids_group_by_canonical_event_id_not_metric_name_or_payload_id() -> TestResult<()> {
    let _serial = SERIAL.lock().await;
    let f = Fixture::start().await?;
    let router = f.router();
    let time = "2026-02-10T12:00:00Z";
    let mut first = metric(3.0, time);
    first["metricId"] = json!("payload-id-a");
    f.event("event-a", time, first).await?;
    let mut second = metric(2.0, time);
    second["metricId"] = json!("payload-id-b");
    f.event("event-b", time, second).await?;
    let result = breakdown(
        &router,
        json!({"name":["latency"],"groupBy":["metricId"],"aggregation":"sum"}),
    )
    .await?;
    assert_eq!(
        result["groups"].as_array().map(|groups| groups.len()),
        Some(2)
    );
    assert_eq!(
        group(&result, 0)["dimensions"],
        json!({"metricId":"event-a"})
    );
    assert_eq!(group(&result, 0)["value"], json!(3));
    assert_eq!(
        group(&result, 1)["dimensions"],
        json!({"metricId":"event-b"})
    );
    assert_eq!(group(&result, 1)["value"], json!(2));
    Ok(())
}

#[tokio::test]
async fn mixed_cost_units_report_null_and_missing_costs_report_null_summary() -> TestResult<()> {
    let _serial = SERIAL.lock().await;
    let f = Fixture::start().await?;
    let router = f.router();
    let time = "2026-02-10T12:00:00Z";
    let mut usd = metric(2.0, time);
    usd["costUnit"] = json!("USD");
    f.event("mixed-usd", time, usd).await?;
    let mut eur = metric(4.0, time);
    eur["costUnit"] = json!("EUR");
    f.event("mixed-eur", time, eur).await?;
    let result = breakdown(
        &router,
        json!({"name":["latency"],"groupBy":["costUnit"],"aggregation":"sum"}),
    )
    .await?;
    assert_eq!(result["groups"].as_array().map(|a| a.len()), Some(2));
    assert_eq!(group(&result, 0)["dimensions"], json!({"costUnit":"EUR"}));
    assert_eq!(group(&result, 0)["value"], json!(4));
    assert_eq!(group(&result, 0)["estimatedCost"], Value::Null);
    assert_eq!(group(&result, 1)["dimensions"], json!({"costUnit":"USD"}));
    assert_eq!(group(&result, 1)["estimatedCost"], Value::Null);
    Ok(())
}

#[tokio::test]
async fn labels_grouping_excludes_missing_and_blank_keys_and_keeps_normalized_values()
-> TestResult<()> {
    let _serial = SERIAL.lock().await;
    let f = Fixture::start().await?;
    let router = f.router();
    let time = "2026-02-10T12:00:00Z";
    let mut prod = metric(2.0, time);
    prod["labels"] = json!({"env":"prod"});
    f.event("labels-prod-1", time, prod).await?;
    let mut prod2 = metric(3.0, time);
    prod2["labels"] = json!({"env":" prod "});
    f.event("labels-prod-2", time, prod2).await?;
    let mut blank = metric(5.0, time);
    blank["labels"] = json!({"env":""});
    f.event("labels-blank", time, blank).await?;
    f.event("labels-missing", time, metric(7.0, time)).await?;

    let result = breakdown(
        &router,
        json!({"name":["latency"],"groupBy":["env"],"aggregation":"sum"}),
    )
    .await?;
    assert_eq!(result["groups"].as_array().map(|a| a.len()), Some(1));
    assert_eq!(group(&result, 0)["dimensions"], json!({"env":"prod"}));
    assert_eq!(group(&result, 0)["value"], json!(5));
    Ok(())
}

#[tokio::test]
async fn count_distinct_uses_the_validated_dimension_column() -> TestResult<()> {
    let _serial = SERIAL.lock().await;
    let f = Fixture::start().await?;
    let router = f.router();
    let time = "2026-02-10T12:00:00Z";
    let mut first = metric(1.0, time);
    first["traceId"] = json!("t1");
    f.event("distinct-1", time, first).await?;
    let mut second = metric(2.0, time);
    second["traceId"] = json!("t1");
    f.event("distinct-2", time, second).await?;
    let mut third = metric(3.0, time);
    third["traceId"] = json!("t2");
    f.event("distinct-3", time, third).await?;

    let result = breakdown(
        &router,
        json!({"name":["latency"],"groupBy":["name"],"aggregation":"count_distinct","distinctColumn":"traceId"}),
    )
    .await?;
    assert_eq!(group(&result, 0)["value"], json!(2));
    Ok(())
}

#[tokio::test]
async fn count_distinct_without_distinct_column_reports_the_refine_issue() -> TestResult<()> {
    let _serial = SERIAL.lock().await;
    let f = Fixture::start().await?;
    let router = f.router();
    let result = failure(
        &router,
        json!({"name":["latency"],"groupBy":["name"],"aggregation":"count_distinct"}),
    )
    .await?;
    assert_eq!(
        result,
        json!({"error":"Invalid request body","issues":[{"field":"distinctColumn","message":"distinctColumn is required when aggregation is 'count_distinct'"}]})
    );
    Ok(())
}

#[tokio::test]
async fn tied_groups_have_stable_membership_and_order_at_limit() -> TestResult<()> {
    let _serial = SERIAL.lock().await;
    let f = Fixture::start().await?;
    let router = f.router();
    let time = "2026-02-10T12:00:00Z";
    let names = [
        "zulu", "charlie", "yankee", "beta", "delta", "alpha", "echo", "foxtrot",
    ];
    for name in names {
        let mut event = metric(1.0, time);
        event["name"] = json!(name);
        f.event(name, time, event).await?;
    }
    for direction in ["ASC", "DESC"] {
        let result = breakdown(
            &router,
            json!({"name":names,"groupBy":["name"],"aggregation":"sum","orderDirection":direction,"limit":2}),
        )
        .await?;
        assert_eq!(
            result["groups"].as_array().map(|groups| groups.len()),
            Some(2)
        );
        assert_eq!(group(&result, 0)["dimensions"], json!({"name":"alpha"}));
        assert_eq!(group(&result, 1)["dimensions"], json!({"name":"beta"}));
        assert_eq!(group(&result, 0)["value"], json!(1));
        assert_eq!(group(&result, 1)["value"], json!(1));
    }
    Ok(())
}

#[tokio::test]
async fn order_direction_asc_and_limit_truncate_the_top_groups() -> TestResult<()> {
    let _serial = SERIAL.lock().await;
    let f = Fixture::start().await?;
    let router = f.router();
    let time = "2026-02-10T12:00:00Z";
    for (id, name, value) in [
        ("asc-a", "alpha", 10.0),
        ("asc-b", "beta", 5.0),
        ("asc-c", "gamma", 1.0),
    ] {
        let mut payload = metric(value, time);
        payload["name"] = json!(name);
        f.event(id, time, payload).await?;
    }
    let result = breakdown(
        &router,
        json!({"name":["alpha","beta","gamma"],"groupBy":["name"],"aggregation":"sum","orderDirection":"ASC","limit":2}),
    )
    .await?;
    assert_eq!(result["groups"].as_array().map(|a| a.len()), Some(2));
    assert_eq!(group(&result, 0)["dimensions"], json!({"name":"gamma"}));
    assert_eq!(group(&result, 0)["value"], json!(1));
    assert_eq!(group(&result, 1)["dimensions"], json!({"name":"beta"}));
    assert_eq!(group(&result, 1)["value"], json!(5));
    Ok(())
}

#[tokio::test]
async fn value_grouping_renders_js_number_strings_and_nulls_for_non_numeric_payloads()
-> TestResult<()> {
    let _serial = SERIAL.lock().await;
    let f = Fixture::start().await?;
    let router = f.router();
    let time = "2026-02-10T12:00:00Z";
    let numeric = metric(1.5, time);
    f.event("value-numeric", time, numeric).await?;
    let mut broken = metric(0.0, time);
    broken["value"] = json!("not-a-number");
    f.event("value-broken-1", time, broken.clone()).await?;
    f.event("value-broken-2", time, broken).await?;
    let result = breakdown(
        &router,
        json!({"name":["latency"],"groupBy":["value"],"aggregation":"count"}),
    )
    .await?;
    assert_eq!(result["groups"].as_array().map(|a| a.len()), Some(2));
    assert_eq!(group(&result, 0)["dimensions"], json!({"value":"1.5"}));
    assert_eq!(group(&result, 0)["value"], json!(1));
    assert_eq!(group(&result, 1)["dimensions"], json!({"value":null}));
    assert_eq!(group(&result, 1)["value"], json!(0));
    Ok(())
}

#[tokio::test]
async fn execution_source_grouping_falls_back_to_the_older_source_key() -> TestResult<()> {
    let _serial = SERIAL.lock().await;
    let f = Fixture::start().await?;
    let router = f.router();
    let time = "2026-02-10T12:00:00Z";
    let mut modern = metric(2.0, time);
    modern["executionSource"] = json!("offline");
    f.event("exec-modern", time, modern).await?;
    let mut older_data = metric(3.0, time);
    older_data["source"] = json!("offline");
    f.event("exec-legacy", time, older_data).await?;
    let result = breakdown(
        &router,
        json!({"name":["latency"],"groupBy":["executionSource"],"aggregation":"sum"}),
    )
    .await?;
    assert_eq!(result["groups"].as_array().map(|a| a.len()), Some(1));
    assert_eq!(
        group(&result, 0)["dimensions"],
        json!({"executionSource":"offline"})
    );
    assert_eq!(group(&result, 0)["value"], json!(5));
    Ok(())
}

#[tokio::test]
async fn timestamp_grouping_renders_the_js_date_string() -> TestResult<()> {
    const CHILD_MARKER: &str = "SCARLETT_METRIC_BREAKDOWN_DATE_TEST_CHILD";
    if std::env::var(CHILD_MARKER).as_deref() != Ok("1") {
        let (_, module) = module_path!()
            .split_once("::")
            .ok_or("missing test module path")?;
        let test_name = format!("{module}::timestamp_grouping_renders_the_js_date_string");
        let output = std::process::Command::new(std::env::current_exe()?)
            .args(["--exact", &test_name, "--nocapture"])
            .env("TZ", "UTC")
            .env(CHILD_MARKER, "1")
            .output()?;
        assert!(
            output.status.success() && String::from_utf8_lossy(&output.stdout).contains("1 passed"),
            "UTC child test did not pass exactly once:\n{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        return Ok(());
    }
    assert_eq!(std::env::var("TZ").as_deref(), Ok("UTC"));
    let _serial = SERIAL.lock().await;
    let f = Fixture::start().await?;
    let router = f.router();
    let time = "2026-02-10T12:34:56Z";
    f.event("ts-1", time, metric(3.0, time)).await?;
    let result = breakdown(
        &router,
        json!({"name":["latency"],"groupBy":["timestamp"],"aggregation":"sum"}),
    )
    .await?;
    assert_eq!(
        group(&result, 0)["dimensions"]["timestamp"],
        json!("Tue Feb 10 2026 12:34:56 GMT+0000 (Coordinated Universal Time)")
    );
    assert_eq!(group(&result, 0)["value"], json!(3));
    Ok(())
}

#[tokio::test]
async fn validation_errors_mirror_the_pinned_schema_messages() -> TestResult<()> {
    let _serial = SERIAL.lock().await;
    let f = Fixture::start().await?;
    let router = f.router();
    let time = "2026-02-10T12:00:00Z";
    f.event("validation-1", time, metric(1.0, time)).await?;
    let cases = [
        (
            json!({"groupBy":["name"],"aggregation":"sum"}),
            json!({"error":"Invalid request body","issues":[{"field":"name","message":"Invalid input: expected array, received undefined"}]}),
        ),
        (
            json!({"name":["latency"],"groupBy":[],"aggregation":"sum"}),
            json!({"error":"Invalid request body","issues":[{"field":"groupBy","message":"Too small: expected array to have >=1 items"}]}),
        ),
        (
            json!({"name":["latency"],"groupBy":["name"],"aggregation":"median"}),
            json!({"error":"Invalid request body","issues":[{"field":"aggregation","message":"Invalid option: expected one of \"sum\"|\"avg\"|\"min\"|\"max\"|\"count\"|\"count_distinct\"|\"last\""}]}),
        ),
        (
            json!({"name":["latency"],"groupBy":["name"],"aggregation":"sum","limit":0}),
            json!({"error":"Invalid request body","issues":[{"field":"limit","message":"Too small: expected number to be >0"}]}),
        ),
        (
            json!({"name":["latency"],"groupBy":["name"],"aggregation":"sum","limit":1.5}),
            json!({"error":"Invalid request body","issues":[{"field":"limit","message":"Invalid input: expected int, received number"}]}),
        ),
        (
            json!({"name":["latency"],"groupBy":["name"],"aggregation":"sum","limit":2000}),
            json!({"error":"Invalid request body","issues":[{"field":"limit","message":"Too big: expected number to be <=1000"}]}),
        ),
        (
            json!({"name":["latency"],"groupBy":["name"],"aggregation":"sum","orderDirection":"up"}),
            json!({"error":"Invalid request body","issues":[{"field":"orderDirection","message":"Invalid option: expected one of \"ASC\"|\"DESC\""}]}),
        ),
        (
            json!({"name":["latency"],"groupBy":[1],"aggregation":"sum"}),
            json!({"error":"Invalid request body","issues":[{"field":"groupBy.0","message":"Invalid input: expected string, received number"}]}),
        ),
    ];
    for (request, expected) in cases {
        let result = failure(&router, request.clone()).await?;
        assert_eq!(result, expected, "{request}");
    }
    Ok(())
}

#[tokio::test]
async fn top_k_still_works_when_the_unbounded_group_count_is_rejected() -> TestResult<()> {
    let _serial = SERIAL.lock().await;
    let f = Fixture::start().await?;
    let router = f.router();
    sqlx::query("INSERT INTO scarlett_observability_events (kind,id,timestamp,payload,project_id) SELECT 'metric','bound-' || n,now(),jsonb_build_object('name','latency','value',n,'provider','provider-' || n),'00000000-0000-4000-8000-000000000001'::uuid FROM generate_series(1,1025) n")
        .execute(&f.pool).await?;
    let mut query = json!({"name":["latency"],"groupBy":["provider"],"aggregation":"sum"});
    let (status, body) = send(&router, Body::from(query.to_string())).await?;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        body,
        json!({"error":"Metric breakdown result exceeds the response budget"})
    );
    query["limit"] = json!(1);
    let body = breakdown(&router, query).await?;
    assert_eq!(
        body["groups"],
        json!([{"dimensions":{"provider":"provider-1025"},"value":1025,"estimatedCost":null,"costUnit":null}])
    );
    Ok(())
}

#[tokio::test]
async fn foreign_scope_rows_stay_out_of_the_baseline() -> TestResult<()> {
    let _serial = SERIAL.lock().await;
    let f = Fixture::start().await?;
    let router = f.router();
    let time = "2026-02-10T12:00:00Z";
    f.event("baseline-1", time, metric(4.0, time)).await?;
    let mut foreign = metric(100.0, time);
    foreign["organizationId"] = json!("other-org");
    f.event("foreign-org", time, foreign).await?;
    let mut foreign_user = metric(200.0, time);
    foreign_user["userId"] = json!("other-user");
    f.event("foreign-user", time, foreign_user).await?;
    let result = breakdown(
        &router,
        json!({"name":["latency"],"groupBy":["name"],"aggregation":"sum"}),
    )
    .await?;
    assert_eq!(result["groups"].as_array().map(|a| a.len()), Some(1));
    assert_eq!(group(&result, 0)["value"], json!(4));
    Ok(())
}
