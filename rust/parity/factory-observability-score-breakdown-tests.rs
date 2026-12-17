use std::{
    error::Error,
    sync::{Arc, LazyLock},
    time::Duration,
};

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

const PATH: &str = "/api/observability/scores/breakdown";
const LIMIT: Duration = Duration::from_secs(8);
/// Mirrors the native overflow issue text so the row/byte cap regressions
/// assert the exact documented message rather than a re-derived string.
const OVERFLOW_MESSAGE: &str = "Score breakdown result exceeds native limit";
type TestResult<T> = Result<T, Box<dyn Error>>;

/// The native admission semaphore is process-wide and bounded to two
/// concurrent reads, so these mounted regressions run one at a time to keep the
/// happy-path assertions deterministic rather than racing for permits.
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
        crate::units::observability_store::install(&pool).await?;
        Ok(Self { db, pool })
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

    async fn event(&self, kind: &str, id: &str, timestamp: &str, payload: Value) -> TestResult<()> {
        sqlx::query("INSERT INTO scarlett_observability_events (kind,id,timestamp,payload) VALUES ($1,$2,$3::text::timestamptz,$4)")
            .bind(kind).bind(id).bind(timestamp).bind(payload).execute(&self.pool).await?;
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

async fn breakdown(router: &Router, query: Value) -> TestResult<Value> {
    let (status, result) = send(router, Body::from(query.to_string()), None).await?;
    assert_eq!(status, StatusCode::OK, "{query} -> {result}");
    Ok(result)
}

fn score(score: f64) -> Value {
    json!({"scorerId":"judge", "scoreSource":"offline", "executionSource":"offline", "score":score, "tags":["release","review"], "metadata":{"detail":{"ok":true},"nullable":null}})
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
async fn multiple_groups_sum_orders_by_value_desc_with_nulls_last_and_excludes_foreign_scope()
-> TestResult<()> {
    let _serial = SERIAL.lock().await;
    let f = Fixture::start().await?;
    let router = f.router(true);
    let time = "2026-02-10T12:00:00Z";
    for (id, env, value) in [
        ("p1", json!("prod"), 5.0),
        ("p2", json!("prod"), 3.0),
        ("s1", json!("staging"), 7.0),
        ("d1", json!("dev"), 2.0),
        ("n1", Value::Null, 1.0),
    ] {
        let mut payload = score(value);
        payload["environment"] = env;
        f.event("score", id, time, payload).await?;
    }
    let mut foreign = score(100.0);
    foreign["environment"] = json!("prod");
    foreign["organizationId"] = json!("other-org");
    f.event("score", "foreign-org", time, foreign).await?;
    let mut foreign_user = score(100.0);
    foreign_user["environment"] = json!("prod");
    foreign_user["userId"] = json!("other-user");
    f.event("score", "foreign-user", time, foreign_user).await?;

    let result = breakdown(
        &router,
        json!({"scorerId":"judge","groupBy":["environment"],"aggregation":"sum"}),
    )
    .await?;
    assert_eq!(result["groups"].as_array().map(|a| a.len()), Some(4));
    assert_eq!(group(&result, 0)["dimensions"]["environment"], json!("prod"));
    assert_eq!(group(&result, 0)["value"], json!(8));
    assert_eq!(group(&result, 1)["dimensions"]["environment"], json!("staging"));
    assert_eq!(group(&result, 1)["value"], json!(7));
    assert_eq!(group(&result, 2)["dimensions"]["environment"], json!("dev"));
    assert_eq!(group(&result, 2)["value"], json!(2));
    assert_eq!(group(&result, 3)["dimensions"]["environment"], Value::Null);
    assert_eq!(group(&result, 3)["value"], json!(1));
    Ok(())
}

#[tokio::test]
async fn null_and_empty_dimensions_map_to_null_and_score_renders_js_number_string() -> TestResult<()>
{
    let _serial = SERIAL.lock().await;
    let f = Fixture::start().await?;
    let router = f.router(true);
    let time = "2026-02-10T12:00:00Z";
    // Empty environment string and missing environment both render as null.
    for (id, env, value) in [
        ("empty", json!(""), 4.0),
        ("missing", Value::Null, 3.0),
        ("prod", json!("prod"), 10.0),
    ] {
        let mut payload = score(value);
        payload["environment"] = env;
        f.event("score", id, time, payload).await?;
    }
    let result = breakdown(
        &router,
        json!({"scorerId":"judge","groupBy":["environment"],"aggregation":"sum"}),
    )
    .await?;
    // prod(10) first; empty and missing both null and tie at 4/3, ordered by value.
    assert_eq!(group(&result, 0)["dimensions"]["environment"], json!("prod"));
    assert_eq!(group(&result, 0)["value"], json!(10));
    assert_eq!(group(&result, 1)["dimensions"]["environment"], Value::Null);
    assert_eq!(group(&result, 1)["value"], json!(4));
    assert_eq!(group(&result, 2)["dimensions"]["environment"], Value::Null);
    assert_eq!(group(&result, 2)["value"], json!(3));

    // Score dimension renders through String(Number(x)): integral drops the .0.
    let score_result = breakdown(
        &router,
        json!({"scorerId":"judge","groupBy":["score"],"aggregation":"sum"}),
    )
    .await?;
    let mut seen = Vec::new();
    for index in 0..score_result["groups"].as_array().map_or(0, |a| a.len()) {
        seen.push(group(&score_result, index)["dimensions"]["score"].clone());
    }
    assert!(seen.contains(&json!("10")), "{seen:?}");
    assert!(seen.iter().all(|v| v.is_string()), "{seen:?}");
    Ok(())
}

#[tokio::test]
async fn filters_combine_timestamp_range_execution_source_tags_and_metadata() -> TestResult<()> {
    let _serial = SERIAL.lock().await;
    let f = Fixture::start().await?;
    let router = f.router(true);
    // In-range, executionSource=offline, tags include release+review, metadata matches.
    f.event(
        "score",
        "match",
        "2026-02-10T05:00:00Z",
        score(6.0),
    )
    .await?;
    // Out of range (before start).
    f.event(
        "score",
        "too-old",
        "2026-02-09T05:00:00Z",
        score(100.0),
    )
    .await?;
    // Wrong execution source.
    let mut wrong_exec = score(100.0);
    wrong_exec["executionSource"] = json!("online");
    f.event("score", "wrong-exec", "2026-02-10T05:00:00Z", wrong_exec).await?;
    // Missing required tag.
    let mut wrong_tags = score(100.0);
    wrong_tags["tags"] = json!(["review"]);
    f.event("score", "wrong-tags", "2026-02-10T05:00:00Z", wrong_tags).await?;
    // Extra metadata key breaks equality.
    let mut wrong_meta = score(100.0);
    wrong_meta["metadata"]["detail"]["ok"] = json!(false);
    f.event("score", "wrong-meta", "2026-02-10T05:00:00Z", wrong_meta).await?;

    let result = breakdown(
        &router,
        json!({
            "scorerId":"judge",
            "groupBy":["environment"],
            "aggregation":"sum",
            "filters":{
                "timestamp":{"start":"2026-02-10T00:00:00Z","end":"2026-02-11T00:00:00Z"},
                "executionSource":"offline",
                "tags":["release","review"],
                "metadata":{"detail":{"ok":true},"nullable":null}
            }
        }),
    )
    .await?;
    assert_eq!(group(&result, 0)["value"], json!(6));
    assert_eq!(group(&result, 0)["dimensions"]["environment"], Value::Null);
    Ok(())
}

#[tokio::test]
async fn invalid_group_by_key_reports_pinned_500_message() -> TestResult<()> {
    let _serial = SERIAL.lock().await;
    let f = Fixture::start().await?;
    let router = f.router(true);
    f.event("score", "one", "2026-02-10T10:00:00Z", score(2.5)).await?;
    let (status, result) = send(
        &router,
        Body::from(
            json!({"scorerId":"judge","groupBy":["nope"],"aggregation":"sum"}).to_string(),
        ),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(result["error"], "Invalid groupBy column(s): nope");
    // The excluded complex columns also fail resolution.
    for key in ["tags", "metadata", "scope", "cursorId", "xactId"] {
        let (status, result) = send(
            &router,
            Body::from(
                json!({"scorerId":"judge","groupBy":[key],"aggregation":"sum"}).to_string(),
            ),
            None,
        )
        .await?;
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{key}");
        assert_eq!(result["error"], format!("Invalid groupBy column(s): {key}"));
    }
    Ok(())
}

#[tokio::test]
async fn zod_issues_follow_schema_shape_order_and_typed_messages() -> TestResult<()> {
    let _serial = SERIAL.lock().await;
    let f = Fixture::start().await?;
    let router = f.router(true);
    let cases: [(Value, Vec<(&str, &str)>); 6] = [
        (
            json!({"groupBy":[],"aggregation":"sum"}),
            vec![
                ("scorerId", "Invalid input: expected string, received undefined"),
                ("groupBy", "Too small: expected array to have >=1 items"),
            ],
        ),
        (
            json!({"scorerId":5,"groupBy":"environment","aggregation":"sum"}),
            vec![
                ("scorerId", "Invalid input: expected string, received number"),
                ("groupBy", "Invalid input: expected array, received string"),
            ],
        ),
        (
            json!({"scorerId":"judge","groupBy":["environment",7],"aggregation":"sum"}),
            vec![("groupBy.1", "Invalid input: expected string, received number")],
        ),
        (
            json!({"scorerId":"judge","groupBy":["environment"],"aggregation":"median"}),
            vec![(
                "aggregation",
                "Invalid option: expected one of \"sum\"|\"avg\"|\"min\"|\"max\"|\"count\"|\"count_distinct\"|\"last\"",
            )],
        ),
        (
            json!({"scorerId":"judge","groupBy":[],"aggregation":"sum","filters":{"traceId":9}}),
            vec![
                ("groupBy", "Too small: expected array to have >=1 items"),
                ("filters.traceId", "Invalid input: expected string, received number"),
            ],
        ),
        (
            json!({"scorerId":"judge","groupBy":["environment"],"aggregation":"sum","filters":{"metadata":[1]}}),
            vec![(
                "filters.metadata",
                "Invalid input: expected record, received array",
            )],
        ),
    ];
    for (body, expected) in cases {
        let (status, result) = send(&router, Body::from(body.to_string()), None).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body} -> {result}");
        assert_eq!(result["error"], "Invalid request body");
        let issues = result["issues"].as_array().expect("issues array");
        assert_eq!(issues.len(), expected.len(), "{body} -> {result}");
        for (issue, (field, message)) in issues.iter().zip(expected) {
            assert_eq!(issue["field"], json!(field), "{body}");
            assert_eq!(issue["message"], json!(message), "{body}");
        }
    }
    Ok(())
}

#[tokio::test]
async fn query_score_source_falls_back_and_body_wins() -> TestResult<()> {
    let _serial = SERIAL.lock().await;
    let f = Fixture::start().await?;
    let router = f.router(true);
    let time = "2026-02-10T12:00:00Z";
    let mut offline = score(3.0);
    offline["scoreSource"] = json!("offline");
    f.event("score", "offline-1", time, offline).await?;
    let mut prod = score(9.0);
    prod["scoreSource"] = json!("prod");
    f.event("score", "prod-1", time, prod).await?;

    // No body scoreSource: query scoreSource=prod filters to prod only.
    let request = Request::builder()
        .method(Method::POST)
        .uri(format!("{PATH}?scoreSource=prod"))
        .header(header::HOST, "localhost")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(
            json!({"scorerId":"judge","groupBy":["scoreSource"],"aggregation":"sum"}).to_string(),
        ))?;
    let response = timeout(LIMIT, router.clone().oneshot(request)).await??;
    let status = response.status();
    let bytes = timeout(LIMIT, to_bytes(response.into_body(), 64 * 1024)).await??;
    let result: Value = serde_json::from_slice(&bytes)?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(group(&result, 0)["dimensions"]["scoreSource"], json!("prod"));
    assert_eq!(group(&result, 0)["value"], json!(9));

    // Body scoreSource wins over query scoreSource.
    let result = breakdown(
        &router,
        json!({"scorerId":"judge","scoreSource":"offline","groupBy":["scoreSource"],"aggregation":"sum"}),
    )
    .await?;
    assert_eq!(group(&result, 0)["dimensions"]["scoreSource"], json!("offline"));
    assert_eq!(group(&result, 0)["value"], json!(3));
    Ok(())
}

#[tokio::test]
async fn score_timestamp_domain_and_legacy_source_match_storage() -> TestResult<()> {
    let _serial = SERIAL.lock().await;
    let f = Fixture::start().await?;
    let router = f.router(true);
    // Legacy `source`-only rows (no promoted scoreSource/executionSource) must be
    // resolved through the data-side COALESCE, and the timestamp bound must keep
    // stored precision: a sub-millisecond instant falls outside the millisecond
    // truncated bound but inside the next whole-millisecond bound. The explicit
    // executionSource promotes over the legacy source so the conflicting row is
    // filtered out by the resolved executionSource condition.
    let legacy = |value| json!({"scorerId":"judge", "source":"offline", "score":value});
    f.event("score", "exact-ms", "2026-02-10T00:00:00.123Z", legacy(2))
        .await?;
    f.event("score", "within-ms", "2026-02-10T00:00:00.123999Z", legacy(5))
        .await?;
    let mut conflicting = legacy(11);
    conflicting["executionSource"] = json!("manual");
    f.event("score", "conflicting", "2026-02-10T00:00:00.123Z", conflicting)
        .await?;

    let mut request = json!({"scorerId":"judge","scoreSource":"offline","groupBy":["scorerId"],"aggregation":"sum","filters":{"source":"offline","timestamp":{"end":"2026-02-10T00:00:00.123999Z"}}});
    let result = breakdown(&router, request.clone()).await?;
    assert_eq!(group(&result, 0)["value"], json!(2));
    request["filters"]["timestamp"]["end"] = json!("2026-02-10T00:00:00.124Z");
    let result = breakdown(&router, request.clone()).await?;
    assert_eq!(group(&result, 0)["value"], json!(7));

    for (input, status, expected) in [
        (
            json!({"toString":"x"}),
            StatusCode::BAD_REQUEST,
            json!({"error":"Invalid request body","issues":[{"field":"filters.timestamp.end","message":"Invalid input: expected date, received object"}]}),
        ),
        (
            json!("+010000-01-01T00:00:00.000Z"),
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error":"time zone displacement out of range: \"+010000-01-01T00:00:00.000Z\""}),
        ),
        (
            json!("-000001-01-01T00:00:00.000Z"),
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error":"invalid input syntax for type timestamp with time zone: \"-000001-01-01T00:00:00.000Z\""}),
        ),
    ] {
        request["filters"]["timestamp"]["end"] = input;
        assert_eq!(
            send(&router, Body::from(request.to_string()), None).await?,
            (status, expected)
        );
    }
    Ok(())
}

#[tokio::test]
async fn disabled_store_reports_validation_400_before_domain_501() -> TestResult<()> {
    let _serial = SERIAL.lock().await;
    let f = Fixture::start().await?;
    let router = f.router(false);
    f.event("score", "one", "2026-02-10T10:00:00Z", score(2.5)).await?;
    // Valid body against a disabled store yields the pinned 501 domain error.
    let (status, result) = send(
        &router,
        Body::from(
            json!({"scorerId":"judge","groupBy":["environment"],"aggregation":"sum"}).to_string(),
        ),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_IMPLEMENTED);
    assert_eq!(result["error"], "Observability storage domain is not available");
    // Validation runs before the local gate, so a bad body still reports 400.
    let (status, result) = send(
        &router,
        Body::from(json!({"scorerId":"judge","groupBy":[],"aggregation":"sum"}).to_string()),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(result["error"], "Invalid request body");
    Ok(())
}

#[tokio::test]
async fn last_and_count_aggregate_per_group_by_timestamp_and_score() -> TestResult<()> {
    let _serial = SERIAL.lock().await;
    let f = Fixture::start().await?;
    let router = f.router(true);
    let mut older = score(1.0);
    older["environment"] = json!("prod");
    f.event("score", "old", "2026-02-10T10:00:00Z", older).await?;
    let mut newer = score(5.0);
    newer["environment"] = json!("prod");
    f.event("score", "new", "2026-02-10T11:00:00Z", newer).await?;
    let mut dev = score(2.0);
    dev["environment"] = json!("dev");
    f.event("score", "dev-1", "2026-02-10T09:00:00Z", dev).await?;

    // last: newest score per group ordered by timestamp desc.
    let last = breakdown(
        &router,
        json!({"scorerId":"judge","groupBy":["environment"],"aggregation":"last"}),
    )
    .await?;
    assert_eq!(group(&last, 0)["dimensions"]["environment"], json!("prod"));
    assert_eq!(group(&last, 0)["value"], json!(5));
    assert_eq!(group(&last, 1)["dimensions"]["environment"], json!("dev"));
    assert_eq!(group(&last, 1)["value"], json!(2));

    // count: number of score rows per group.
    let count = breakdown(
        &router,
        json!({"scorerId":"judge","groupBy":["environment"],"aggregation":"count"}),
    )
    .await?;
    assert_eq!(group(&count, 0)["dimensions"]["environment"], json!("prod"));
    assert_eq!(group(&count, 0)["value"], json!(2));
    assert_eq!(group(&count, 1)["dimensions"]["environment"], json!("dev"));
    assert_eq!(group(&count, 1)["value"], json!(1));
    Ok(())
}

#[tokio::test]
async fn filters_scorer_id_array_intersects_and_empty_score_source_is_skipped() -> TestResult<()> {
    let _serial = SERIAL.lock().await;
    let f = Fixture::start().await?;
    let router = f.router(true);
    let time = "2026-02-10T12:00:00Z";
    let mut judge = score(4.0);
    judge["scoreSource"] = json!("online");
    f.event("score", "judge-1", time, judge).await?;
    let mut other = score(100.0);
    other["scorerId"] = json!("another");
    other["scoreSource"] = json!("online");
    f.event("score", "other-1", time, other).await?;

    // Top-level scorerId=judge plus filters.scorerId=["another"] intersect to empty.
    let empty = breakdown(
        &router,
        json!({
            "scorerId":"judge",
            "groupBy":["scoreSource"],
            "aggregation":"sum",
            "filters":{"scorerId":["another"]}
        }),
    )
    .await?;
    assert_eq!(empty["groups"].as_array().map(|a| a.len()), Some(0));

    // filters.scorerId=["judge","another"] keeps the judge rows.
    let kept = breakdown(
        &router,
        json!({
            "scorerId":"judge",
            "groupBy":["scoreSource"],
            "aggregation":"sum",
            "filters":{"scorerId":["judge","another"]}
        }),
    )
    .await?;
    assert_eq!(group(&kept, 0)["dimensions"]["scoreSource"], json!("online"));
    assert_eq!(group(&kept, 0)["value"], json!(4));

    // Empty filters.scoreSource is falsy and skipped, so both score sources pass.
    let mut offline = score(1.0);
    offline["scoreSource"] = json!("offline");
    f.event("score", "offline-1", time, offline).await?;
    let all = breakdown(
        &router,
        json!({
            "scorerId":"judge",
            "groupBy":["scoreSource"],
            "aggregation":"sum",
            "filters":{"scoreSource":""}
        }),
    )
    .await?;
    let sources: Vec<&str> = all["groups"]
        .as_array()
        .expect("groups")
        .iter()
        .filter_map(|g| g["dimensions"]["scoreSource"].as_str())
        .collect();
    assert!(sources.contains(&"online"), "{sources:?}");
    Ok(())
}

#[tokio::test]
async fn timestamp_group_by_renders_js_date_string_in_local_zone() -> TestResult<()> {
    let _serial = SERIAL.lock().await;
    let f = Fixture::start().await?;
    let router = f.router(true);
    let time = "2026-02-10T12:34:56Z";
    f.event("score", "ts-1", time, score(3.0)).await?;
    let result = breakdown(
        &router,
        json!({"scorerId":"judge","groupBy":["timestamp"],"aggregation":"sum"}),
    )
    .await?;
    // Independent oracle: the installed Node runtime renders Date.toString()
    // for the same instant, so the assertion compares against the pinned wire
    // format rather than a re-implementation of it.
    let expected = std::process::Command::new("node")
        .args(["-e", &format!("console.log(new Date('{time}').toString())")])
        .output()
        .map_err(|err| format!("node oracle: {err}"))?;
    assert!(expected.status.success(), "node oracle failed");
    let expected_str = String::from_utf8(expected.stdout)
        .map_err(|err| format!("node oracle utf8: {err}"))?;
    assert_eq!(
        group(&result, 0)["dimensions"]["timestamp"],
        json!(expected_str.trim())
    );
    assert_eq!(group(&result, 0)["value"], json!(3));
    Ok(())
}

#[tokio::test]
async fn duplicate_group_by_key_collapses_to_single_dimension() -> TestResult<()> {
    let _serial = SERIAL.lock().await;
    let f = Fixture::start().await?;
    let router = f.router(true);
    f.event(
        "score",
        "dup-1",
        "2026-02-10T12:00:00Z",
        json!({"scorerId":"judge","scoreSource":"offline","executionSource":"offline","score":3.0,"spanId":"s1"}),
    )
    .await?;
    let dup = breakdown(
        &router,
        json!({"scorerId":"judge","groupBy":["spanId","spanId"],"aggregation":"sum"}),
    )
    .await?;
    let single = breakdown(
        &router,
        json!({"scorerId":"judge","groupBy":["spanId"],"aggregation":"sum"}),
    )
    .await?;
    assert_eq!(group(&dup, 0), group(&single, 0));
    assert_eq!(group(&dup, 0)["dimensions"], json!({"spanId":"s1"}));
    Ok(())
}

#[tokio::test]
async fn two_dimension_groups_report_exact_dimensions_and_order() -> TestResult<()> {
    let _serial = SERIAL.lock().await;
    let f = Fixture::start().await?;
    let router = f.router(true);
    f.event(
        "score",
        "two-1",
        "2026-02-10T12:00:00Z",
        json!({"scorerId":"judge","scoreSource":"online","executionSource":"offline","score":5.0,"spanId":"a"}),
    )
    .await?;
    f.event(
        "score",
        "two-2",
        "2026-02-10T12:00:01Z",
        json!({"scorerId":"judge","scoreSource":"offline","executionSource":"offline","score":3.0,"spanId":"b"}),
    )
    .await?;
    let result = breakdown(
        &router,
        json!({"scorerId":"judge","groupBy":["scoreSource","spanId"],"aggregation":"sum"}),
    )
    .await?;
    assert_eq!(
        group(&result, 0)["dimensions"],
        json!({"scoreSource":"online","spanId":"a"})
    );
    assert_eq!(group(&result, 0)["value"], json!(5));
    assert_eq!(
        group(&result, 1)["dimensions"],
        json!({"scoreSource":"offline","spanId":"b"})
    );
    assert_eq!(group(&result, 1)["value"], json!(3));
    Ok(())
}

#[tokio::test]
async fn exceeding_max_groups_reports_documented_overflow() -> TestResult<()> {
    let _serial = SERIAL.lock().await;
    let f = Fixture::start().await?;
    let router = f.router(true);
    for index in 0..1025 {
        f.event(
            "score",
            &format!("ov-{index}"),
            "2026-02-10T12:00:00Z",
            json!({"scorerId":"judge","scoreSource":"offline","executionSource":"offline","score":1.0,"spanId":format!("span-{index}")}),
        )
        .await?;
    }
    let (status, value) = send(
        &router,
        Body::from(json!({"scorerId":"judge","groupBy":["spanId"],"aggregation":"sum"}).to_string()),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(value["error"], json!(OVERFLOW_MESSAGE));
    Ok(())
}

#[tokio::test]
async fn exceeding_byte_budget_reports_documented_overflow() -> TestResult<()> {
    let _serial = SERIAL.lock().await;
    let f = Fixture::start().await?;
    let router = f.router(true);
    let long = "x".repeat(2100);
    for index in 0..1024 {
        f.event(
            "score",
            &format!("by-{index}"),
            "2026-02-10T12:00:00Z",
            json!({"scorerId":"judge","scoreSource":"offline","executionSource":"offline","score":1.0,"spanId":format!("{long}-{index}")}),
        )
        .await?;
    }
    let (status, value) = send(
        &router,
        Body::from(json!({"scorerId":"judge","groupBy":["spanId"],"aggregation":"sum"}).to_string()),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(value["error"], json!(OVERFLOW_MESSAGE));
    Ok(())
}

#[tokio::test]
async fn json_escaping_can_exceed_the_encoded_budget_without_exceeding_raw_bytes() -> TestResult<()> {
    let _serial = SERIAL.lock().await;
    let f = Fixture::start().await?;
    f.event(
        "score",
        "expanded",
        "2026-02-10T12:00:00Z",
        json!({"scorerId":"judge","score":1,"reason":"\u{1}".repeat(350_000)}),
    )
    .await?;
    let (status, value) = send(
        &f.router(true),
        Body::from(r#"{"scorerId":"judge","groupBy":["reason"],"aggregation":"sum"}"#),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(value, json!({"error":OVERFLOW_MESSAGE}));
    Ok(())
}

#[tokio::test]
async fn exactly_max_groups_returns_all_groups_without_overflow() -> TestResult<()> {
    let _serial = SERIAL.lock().await;
    let f = Fixture::start().await?;
    let router = f.router(true);
    for index in 0..1024 {
        f.event(
            "score",
            &format!("ex-{index}"),
            "2026-02-10T12:00:00Z",
            json!({"scorerId":"judge","scoreSource":"offline","executionSource":"offline","score":1.0,"spanId":format!("span-{index}")}),
        )
        .await?;
    }
    let result = breakdown(
        &router,
        json!({"scorerId":"judge","groupBy":["spanId"],"aggregation":"sum"}),
    )
    .await?;
    assert_eq!(result["groups"].as_array().map(|groups| groups.len()), Some(1024));
    Ok(())
}

#[tokio::test]
async fn count_distinct_resolves_to_sum_like_the_pinned_handler() -> TestResult<()> {
    let _serial = SERIAL.lock().await;
    let f = Fixture::start().await?;
    let router = f.router(true);
    f.event(
        "score",
        "cd-1",
        "2026-02-10T12:00:00Z",
        json!({"scorerId":"judge","scoreSource":"offline","executionSource":"offline","score":3.0,"spanId":"same"}),
    )
    .await?;
    f.event(
        "score",
        "cd-2",
        "2026-02-10T12:00:01Z",
        json!({"scorerId":"judge","scoreSource":"offline","executionSource":"offline","score":4.0,"spanId":"same"}),
    )
    .await?;
    let result = breakdown(
        &router,
        json!({"scorerId":"judge","groupBy":["spanId"],"aggregation":"count_distinct"}),
    )
    .await?;
    // Pinned aggregationSql resolves count_distinct to SUM, so 3+4=7 even
    // though only one distinct spanId exists.
    assert_eq!(group(&result, 0)["value"], json!(7));
    Ok(())
}

#[tokio::test]
async fn cancelling_a_blocked_breakdown_leaves_shared_pool_usable_for_writes_and_reads()
-> TestResult<()> {
    let f = Fixture::start().await?;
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
    let request = json!({"scorerId":"judge","groupBy":["scoreSource"],"aggregation":"sum"});
    {
        // The pending breakdown blocks on the exclusive lock; dropping it mid
        // transaction mirrors the query deadline cancel. The close-on-drop mark
        // must close the socket instead of rejoining the pool with an open txn.
        let mut pending = std::pin::pin!(breakdown(&router, request.clone()));
        tokio::select! {
            result = &mut pending => return Err(format!("breakdown finished before lock: {result:?}").into()),
            blocked = wait_for_breakdown_block(&f.pool, blocker_pid) => blocked?,
        }
    }
    blocker.rollback().await?;
    timeout(
        LIMIT,
        sqlx::query("CREATE TABLE score_breakdown_cancellation_probe (value integer)").execute(&pool),
    )
    .await??;
    let visible: bool =
        sqlx::query_scalar("SELECT to_regclass('score_breakdown_cancellation_probe') IS NOT NULL")
            .fetch_one(&f.pool)
            .await?;
    assert!(visible, "shared pool left a write in an open transaction");
    f.event("score", "after-cancel", "2026-02-10T10:00:00Z", score(2.0))
        .await?;
    let result = breakdown(&router, request).await?;
    assert_eq!(group(&result, 0)["value"], json!(2));
    Ok(())
}

async fn wait_for_breakdown_block(pool: &PgPool, blocker_pid: i32) -> TestResult<()> {
    timeout(Duration::from_secs(3), async {
        loop {
            let blocked: bool = sqlx::query_scalar(
                "SELECT EXISTS (SELECT 1 FROM pg_stat_activity WHERE $1 = ANY(pg_blocking_pids(pid)) AND query LIKE '%scarlett_observability_events%')",
            )
            .bind(blocker_pid)
            .fetch_one(pool)
            .await?;
            if blocked {
                break Ok::<(), sqlx::Error>(());
            }
            tokio::task::yield_now().await;
        }
    })
    .await??;
    Ok(())
}

// ---- Date rendering: pinned postgres-date + Date.toString() replication ----

fn node_string(tz: &str, expr: &str) -> String {
    let output = std::process::Command::new("node")
        .env("TZ", tz)
        .args(["-e", expr])
        .output()
        .expect("node oracle runs");
    assert!(
        output.status.success(),
        "node oracle failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).expect("node oracle utf8").trim().to_owned()
}

fn zone(name: &str) -> mastra_om::observe::observer_datetime::ObserverZone {
    mastra_om::observe::observer_datetime::parse_zone(name).expect("zone parses")
}

fn render(tz: &str, micros: i64) -> String {
    let z = zone(tz);
    super::factory_observability_score_breakdown::date::render_timestamp_micros(micros, z, z)
}

#[tokio::test]
async fn paris_zone_names_match_icu_standard_and_summer_variants() -> TestResult<()> {
    let micros: i64 = node_string(
        "UTC",
        "console.log(new Date('2026-02-10T12:34:56Z').getTime() * 1000)",
    )
    .parse()?;
    assert_eq!(
        render("Europe/Paris", micros),
        node_string(
            "Europe/Paris",
            "console.log(new Date('2026-02-10T12:34:56Z').toString())"
        )
    );
    let micros_jul: i64 = node_string(
        "UTC",
        "console.log(new Date('2026-07-10T12:34:56Z').getTime() * 1000)",
    )
    .parse()?;
    assert_eq!(
        render("Europe/Paris", micros_jul),
        node_string(
            "Europe/Paris",
            "console.log(new Date('2026-07-10T12:34:56Z').toString())"
        )
    );
    // The candidate previously printed "Central European Time"; V8 reports the
    // full standard/summer variants.
    assert!(render("Europe/Paris", micros).contains("Central European Standard Time"));
    assert!(render("Europe/Paris", micros_jul).contains("Central European Summer Time"));
    Ok(())
}

#[tokio::test]
async fn chicago_1880_offset_truncates_to_whole_minutes() -> TestResult<()> {
    let micros: i64 = node_string(
        "UTC",
        "console.log(new Date('1880-06-15T12:00:00Z').getTime() * 1000)",
    )
    .parse()?;
    let rendered = render("America/Chicago", micros);
    assert_eq!(
        rendered,
        node_string(
            "America/Chicago",
            "console.log(new Date('1880-06-15T12:00:00Z').toString())"
        )
    );
    // LMT -05:50:36 truncates toward zero minutes.
    assert!(rendered.contains("GMT-0550"), "{rendered}");
    Ok(())
}

#[tokio::test]
async fn year_zero_february_29_rolls_to_march_first() -> TestResult<()> {
    let micros: i64 = node_string(
        "UTC",
        "console.log(new Date('0000-02-29T12:00:00Z').getTime() * 1000)",
    )
    .parse()?;
    // postgres-date constructs Date.UTC(0, 1, 29) through 1900 (not leap) and
    // rolls to Mar 1, then setUTCFullYear(0) keeps the shifted date.
    let expected = node_string(
        "UTC",
        "const d = new Date(Date.UTC(0, 1, 29, 12, 0, 0, 0)); d.setUTCFullYear(0); console.log(d.toString())",
    );
    assert_eq!(render("UTC", micros), expected);
    assert!(expected.contains("Mar 01 0000"));
    Ok(())
}

#[tokio::test]
async fn bc_year_sign_is_dropped_by_the_unanchored_regex() -> TestResult<()> {
    // True instant: year -4 Feb 29 12:00 UTC (PG extract epoch: -62288308800000 ms).
    // postgres-date's unanchored DATE_TIME regex drops the minus sign, so the
    // parsed year is 4; setUTCFullYear(4) on the same instant reproduces the
    // sign-dropped render. The span from proleptic year 4 Feb 29 back to
    // year -4 Feb 29 is 696883 days (two leap days included).
    let micros: i64 = node_string(
        "UTC",
        "console.log(-62288308800000 * 1000)",
    )
    .parse()?;
    let expected = node_string(
        "UTC",
        "const d = new Date(-62288308800000); d.setUTCFullYear(4); console.log(d.toString())",
    );
    assert_eq!(render("UTC", micros), expected);
    assert!(expected.contains("Feb 29 0004"));
    Ok(())
}

#[tokio::test]
async fn expanded_years_render_within_the_js_date_domain() -> TestResult<()> {
    let micros: i64 = node_string(
        "UTC",
        "console.log(Date.UTC(10000, 0, 1, 0, 0, 0, 0) * 1000)",
    )
    .parse()?;
    let rendered = render("UTC", micros);
    assert_eq!(
        rendered,
        node_string(
            "UTC",
            "console.log(new Date(Date.UTC(10000, 0, 1, 0, 0, 0, 0)).toString())"
        )
    );
    assert!(rendered.contains("10000"), "{rendered}");
    // Exactly the JS Date domain maximum (year 275760-09-13T00:00:00Z).
    let max_micros = 8_640_000_000_000_000_000i64;
    assert_eq!(
        render("UTC", max_micros),
        node_string(
            "UTC",
            "console.log(new Date(Date.UTC(275760, 8, 13, 0, 0, 0, 0)).toString())"
        )
    );
    // One millisecond past the domain prints Invalid Date.
    assert_eq!(render("UTC", max_micros + 1000), "Invalid Date");
    // Infinity sentinels render as String(Number(x)).
    assert_eq!(render("UTC", i64::MAX), "Infinity");
    assert_eq!(render("UTC", i64::MIN), "-Infinity");
    Ok(())
}

#[tokio::test]
async fn microsecond_distinct_timestamps_form_separate_groups() -> TestResult<()> {
    let _serial = SERIAL.lock().await;
    let f = Fixture::start().await?;
    let router = f.router(true);
    f.event(
        "score",
        "micro-1",
        "2026-02-10T00:00:00.000001Z",
        score(1.0),
    )
    .await?;
    f.event(
        "score",
        "micro-2",
        "2026-02-10T00:00:00.000002Z",
        score(2.0),
    )
    .await?;
    let result = breakdown(
        &router,
        json!({"scorerId":"judge","groupBy":["timestamp"],"aggregation":"sum"}),
    )
    .await?;
    assert_eq!(
        result["groups"].as_array().map(Vec::len).unwrap_or(0),
        2,
        "{result}"
    );
    // The pinned chain renders at second resolution, so both groups share one
    // dimension string; the exact-microseconds projection keeps the groups
    // distinct at the SQL level.
    assert_eq!(group(&result, 0)["value"], json!(2));
    assert_eq!(group(&result, 1)["value"], json!(1));
    Ok(())
}

#[tokio::test]
async fn infinity_timestamp_renders_as_string_number() -> TestResult<()> {
    let _serial = SERIAL.lock().await;
    let f = Fixture::start().await?;
    let router = f.router(true);
    f.event("score", "inf-1", "infinity", score(5.0)).await?;
    let result = breakdown(
        &router,
        json!({"scorerId":"judge","groupBy":["timestamp"],"aggregation":"sum"}),
    )
    .await?;
    assert_eq!(group(&result, 0)["dimensions"]["timestamp"], json!("Infinity"));
    assert_eq!(group(&result, 0)["value"], json!(5));
    Ok(())
}
