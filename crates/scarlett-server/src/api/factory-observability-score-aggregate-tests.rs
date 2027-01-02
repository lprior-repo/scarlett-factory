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
    sync::{Mutex, MutexGuard, RwLock},
    time::timeout,
};
use tower::ServiceExt as _;

const PATH: &str = "/api/observability/scores/aggregate";
const PERCENTILES: &str = "/api/observability/scores/percentiles";
const LIMIT: Duration = Duration::from_secs(8);
type TestResult<T> = Result<T, Box<dyn Error>>;
// The endpoint has two process-wide admission permits; independently seeded
// fixtures must not consume another test's permit while it holds database locks.
static SCORE_FIXTURE: Mutex<()> = Mutex::const_new(());
pub(super) static DELIBERATE_ADMISSION_SATURATION: RwLock<()> = RwLock::const_new(());

struct Fixture {
    db: ReplayDb,
    pool: PgPool,
    _isolated_admission: MutexGuard<'static, ()>,
}

impl Fixture {
    async fn start() -> TestResult<Self> {
        let _isolated_admission = SCORE_FIXTURE.lock().await;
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

async fn aggregate(router: &Router, query: Value) -> TestResult<Value> {
    let (status, result) = send(router, Body::from(query.to_string()), None).await?;
    assert_eq!(status, StatusCode::OK, "{query} -> {result}");
    Ok(result)
}

fn score(score: f64) -> Value {
    json!({"scorerId":"judge", "scoreSource":"offline", "executionSource":"offline", "score":score, "tags":["release","review"], "metadata":{"detail":{"ok":true},"nullable":null}})
}

async fn seed_filters(f: &Fixture) -> TestResult<()> {
    let time = "2026-02-10T12:00:00Z";
    let mut foreign = score(100.0);
    foreign["organizationId"] = json!("other-org");
    f.event("score", "foreign-org", time, foreign).await?;
    let mut foreign = score(100.0);
    foreign["userId"] = json!("other-user");
    f.event("score", "foreign-user", time, foreign).await?;
    let mut scorer = score(100.0);
    scorer["scorerId"] = json!("other-judge");
    f.event("score", "other-scorer", time, scorer).await?;
    let mut source = score(100.0);
    source["scoreSource"] = json!("other-source");
    f.event("score", "other-source", time, source).await?;
    let mut by_execution = score(100.0);
    by_execution["executionSource"] = json!("other-source");
    f.event("score", "other-execution", time, by_execution)
        .await?;
    let mut tags = score(100.0);
    tags["tags"] = json!(["release"]);
    f.event("score", "other-tags", time, tags).await?;
    let mut metadata = score(100.0);
    metadata["metadata"]["detail"]["extra"] = json!(true);
    f.event("score", "other-metadata", time, metadata).await?;
    let mut missing_null = score(100.0);
    missing_null["metadata"] = json!({"detail":{"ok":true}});
    f.event("score", "missing-metadata-key", time, missing_null)
        .await?;
    f.event("log", "different-kind", time, score(100.0)).await
}

#[tokio::test]
async fn every_scalar_operation_filters_stored_scores_and_preserves_compatible_empty_values()
-> TestResult<()> {
    let f = Fixture::start().await?;
    let router = f.router(true);
    f.event("score", "one", "2026-02-10T10:00:00Z", score(2.5))
        .await?;
    f.event("score", "two", "2026-02-10T10:01:00Z", score(2.5))
        .await?;
    f.event("score", "three", "2026-02-10T10:02:00Z", score(-1.25))
        .await?;
    seed_filters(&f).await?;
    let filters = json!({"scorerId":["judge","another"],"source":"offline","tags":["release","review"],"metadata":{"detail":{"ok":true},"nullable":null}});
    for (operation, value, empty) in [
        ("sum", json!(3.75), Value::Null),
        ("avg", json!(1.25), Value::Null),
        ("min", json!(-1.25), Value::Null),
        ("max", json!(2.5), Value::Null),
        ("count", json!(3), json!(0)),
        ("last", json!(-1.25), Value::Null),
        ("count_distinct", json!(3.75), Value::Null),
    ] {
        let request = json!({"scorerId":"judge","scoreSource":"offline","aggregation":operation,"filters":filters,"ignoredKey":true});
        assert_eq!(
            aggregate(&router, request).await?,
            json!({"value":value}),
            "{operation}"
        );
        let missing = json!({"scorerId":"nobody","aggregation":operation});
        assert_eq!(
            aggregate(&router, missing).await?,
            json!({"value":empty}),
            "{operation}"
        );
    }
    let explicit =
        json!({"scorerId":"judge","aggregation":"count","filters":{"organizationId":"local"}});
    assert_eq!(aggregate(&router, explicit).await?, json!({"value":0}));
    Ok(())
}

#[tokio::test]
async fn comparisons_use_shifted_exclusive_bounds_and_no_result_leaks_from_other_scopes()
-> TestResult<()> {
    let f = Fixture::start().await?;
    let router = f.router(true);
    for (id, timestamp, value) in [
        ("current", "2026-02-10T01:30:00Z", 3.0),
        ("period", "2026-02-10T00:30:00Z", -2.0),
        ("boundary-current", "2026-02-10T02:00:00Z", 100.0),
        ("boundary-period", "2026-02-10T00:00:00Z", 100.0),
        ("day", "2026-02-09T01:30:00Z", 2.0),
        ("week", "2026-02-03T01:30:00Z", 0.0),
    ] {
        f.event("score", id, timestamp, score(value)).await?;
    }
    let mut foreign = score(100.0);
    foreign["userId"] = json!("other-user");
    f.event("score", "hidden", "2026-02-10T00:45:00Z", foreign)
        .await?;
    for (period, previous, change) in [
        ("previous_period", -2, json!(250)),
        ("previous_day", 2, json!(50)),
        ("previous_week", 0, Value::Null),
    ] {
        let req = json!({"scorerId":"judge","aggregation":"sum","comparePeriod":period,"filters":{"timestamp":{"start":"2026-02-10T01:00:00Z","end":"2026-02-10T02:00:00Z","startExclusive":true,"endExclusive":true}}});
        assert_eq!(
            aggregate(&router, req).await?,
            json!({"value":3,"previousValue":previous,"changePercent":change})
        );
    }
    let missing_bound = json!({"scorerId":"judge","aggregation":"count","comparePeriod":"previous_day","filters":{"timestamp":{"start":"2026-02-10T01:00:00Z"}}});
    assert_eq!(aggregate(&router, missing_bound).await?, json!({"value":2}));
    let reversed = json!({"scorerId":"judge","aggregation":"sum","comparePeriod":"previous_day","filters":{"timestamp":{"start":"2026-02-10T02:00:00Z","end":"2026-02-10T01:00:00Z"}}});
    assert_eq!(
        aggregate(&router, reversed).await?,
        json!({"value":null,"previousValue":null,"changePercent":null})
    );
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
        r#"{"scorerId":3,"aggregation":"sum"}"#,
        r#"{"scorerId":"judge","aggregation":"sum","comparePeriod":false}"#,
        r#"{"scorerId":"judge","aggregation":"sum","filters":{"timestamp":{"start":8640000000000001}}}"#,
    ] {
        let (status, result) = send(&router, Body::from(body), None).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body} -> {result}");
        assert_eq!(result["error"], "Invalid request body");
    }
    let valid = r#"{"scorerId":"judge","aggregation":"count"}"#;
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
    assert_eq!(result, json!({"error":"unauthorized"}));
    Ok(())
}

#[tokio::test]
async fn validated_score_body_wins_over_query_and_required_fields_stay_in_body() -> TestResult<()> {
    let f = Fixture::start().await?;
    let router = f.router(true);
    let when = "2026-02-10T10:00:00Z";
    f.event("score", "offline", when, score(9.0)).await?;
    let mut manual = score(2.0);
    manual["scoreSource"] = json!("manual");
    f.event("score", "manual", when, manual).await?;
    let path = format!("{PATH}?scoreSource=manual&scorerId=wrong&aggregation=count");
    let base = json!({"scorerId":"judge","aggregation":"sum"});
    let (status, result) = send_request(
        &router,
        &path,
        "application/json; charset=utf-8",
        Body::from(base.to_string()),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{result}");
    assert_eq!(result, json!({"value":2}));

    let mut with_source = base;
    with_source["scoreSource"] = json!("offline");
    let (status, result) = send_request(
        &router,
        &path,
        "application/json",
        Body::from(with_source.to_string()),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{result}");
    assert_eq!(result, json!({"value":9}));

    let (status, result) = send_request(
        &router,
        &path,
        "application/json",
        Body::from(r#"{"aggregation":"sum"}"#),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{result}");
    assert_eq!(
        result,
        json!({"error":"Invalid request body","issues":[{"field":"scorerId","message":"Invalid input: expected string, received undefined"}]})
    );
    Ok(())
}

#[tokio::test]
async fn score_body_decoding_and_query_projection_match_the_adapter() -> TestResult<()> {
    let f = Fixture::start().await?;
    let router = f.router(true);
    let mut with_source = score(7.0);
    with_source["scoreSource"] = json!("human review");
    f.event(
        "score",
        "manual-review",
        "2026-02-10T10:00:00Z",
        with_source,
    )
    .await?;
    let valid = "\u{feff}{\"scorerId\":\"judge\",\"aggregation\":\"sum\"}";
    let (status, result) = send_request(
        &router,
        &format!("{PATH}?scoreSource=human+review"),
        "application/json",
        Body::from(valid),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{result}");
    assert_eq!(result, json!({"value":7}));
    let (status, result) = send(&router, Body::from("\u{feff}\u{a0}"), None).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        result,
        json!({"error":"Invalid request body","issues":[{"field":"root","message":"Invalid input: expected object, received undefined"}]})
    );
    Ok(())
}

#[tokio::test]
async fn repeated_score_sources_bind_the_driver_text_without_widening_the_filter() -> TestResult<()>
{
    // Given one row whose source is the exact array text, and two component values.
    let f = Fixture::start().await?;
    let router = f.router(true);
    for (id, value, source) in [
        ("array", 7.0, r#"{"manual","human review"}"#),
        ("single", 3.0, "manual"),
        ("other", 9.0, "human review"),
    ] {
        let mut payload = score(value);
        payload["scoreSource"] = json!(source);
        f.event("score", id, "2026-02-10T10:00:00Z", payload)
            .await?;
    }
    // When Hono returns two query values for the optional source.
    let (status, result) = send_request(
        &router,
        &format!("{PATH}?scoreSource=manual&scoreSource=human%20review"),
        "application/json",
        Body::from(r#"{"scorerId":"judge","aggregation":"sum"}"#),
        None,
    )
    .await?;
    // Then the bound text matches exactly one source; it is not an IN filter.
    assert_eq!(status, StatusCode::OK, "{result}");
    assert_eq!(result, json!({"value":7}));
    Ok(())
}

#[tokio::test]
async fn queued_admission_runs_after_capacity_is_released() -> TestResult<()> {
    let f = Fixture::start().await?;
    let _saturation = DELIBERATE_ADMISSION_SATURATION.write().await;
    use crate::units::observability_analytics::{
        OBSERVABILITY_ADMISSION, OBSERVABILITY_ADMISSION_LIMIT,
    };
    let permits = OBSERVABILITY_ADMISSION
        .acquire_many(OBSERVABILITY_ADMISSION_LIMIT as u32)
        .await?;
    let router = f.router(true);
    let queued = send(
        &router,
        Body::from(r#"{"scorerId":"judge","aggregation":"count"}"#),
        None,
    );
    tokio::pin!(queued);
    assert!(futures_util::poll!(&mut queued).is_pending());
    drop(permits);
    let (status, result) = queued.await?;
    assert_eq!(status, StatusCode::OK, "{result}");
    Ok(())
}

#[tokio::test]
async fn text_plain_score_body_is_omitted_before_validation() -> TestResult<()> {
    let f = Fixture::start().await?;
    let router = f.router(true);
    let raw = Body::from(r#"{"scorerId":"judge","aggregation":"count"}"#);
    let (status, result) = send_request(&router, PATH, "text/plain", raw, None).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{result}");
    assert_eq!(
        result,
        json!({"error":"Invalid request body","issues":[{"field":"root","message":"Invalid input: expected object, received undefined"}]})
    );
    Ok(())
}

#[tokio::test]
async fn multipart_score_uses_last_field_and_decodes_json_filters() -> TestResult<()> {
    let f = Fixture::start().await?;
    let router = f.router(true);
    f.event("score", "selected", "2026-02-10T10:00:00Z", score(2.0))
        .await?;
    f.event("score", "outside", "2026-02-09T10:00:00Z", score(9.0))
        .await?;
    let raw = concat!(
        "--score-fixture\r\nContent-Disposition: form-data; name=\"scorerId\"\r\n\r\nother\r\n",
        "--score-fixture\r\nContent-Disposition: form-data; name=\"scorerId\"\r\n\r\njudge\r\n",
        "--score-fixture\r\nContent-Disposition: form-data; name=\"aggregation\"\r\n\r\nsum\r\n",
        "--score-fixture\r\nContent-Disposition: form-data; name=\"filters\"\r\n\r\n",
        "{\"timestamp\":{\"start\":\"2026-02-10T00:00:00Z\"}}\r\n--score-fixture--\r\n"
    );
    let (status, result) = send_request(
        &router,
        PATH,
        "multipart/form-data; boundary=\"score-fixture\"",
        Body::from(raw),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{result}");
    assert_eq!(result, json!({"value":2}));
    Ok(())
}

#[tokio::test]
async fn timestamp_coercion_accepts_older_date_and_rejects_submillisecond_midnight()
-> TestResult<()> {
    let f = Fixture::start().await?;
    let router = f.router(true);
    f.event("score", "prior", "2026-02-09T23:59:59.999Z", score(9.0))
        .await?;
    f.event("score", "matching", "2026-02-10T00:00:00Z", score(2.0))
        .await?;
    let older_data = json!({"scorerId":"judge","aggregation":"sum","filters":{"timestamp":{"start":[2026,2,"10 GMT"]}}});
    assert_eq!(aggregate(&router, older_data).await?, json!({"value":2}));

    let invalid = json!({"scorerId":"judge","aggregation":"sum","filters":{"timestamp":{"start":"2026-02-10T24:00:00.0001Z"}}});
    let (status, result) = send(&router, Body::from(invalid.to_string()), None).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{result}");
    assert_eq!(
        result,
        json!({"error":"Invalid request body","issues":[{"field":"filters.timestamp.start","message":"Invalid input: expected date, received Date"}]})
    );
    Ok(())
}

#[tokio::test]
async fn score_timestamp_domain_and_older_source_match_storage() -> TestResult<()> {
    let f = Fixture::start().await?;
    let router = f.router(true);
    let older_data = |value| json!({"scorerId":"judge", "source":"offline", "score":value});
    f.event(
        "score",
        "exact-ms",
        "2026-02-10T00:00:00.123Z",
        older_data(2),
    )
    .await?;
    f.event(
        "score",
        "within-ms",
        "2026-02-10T00:00:00.123999Z",
        older_data(5),
    )
    .await?;
    let mut conflicting = older_data(11);
    conflicting["executionSource"] = json!("manual");
    f.event(
        "score",
        "conflicting",
        "2026-02-10T00:00:00.123Z",
        conflicting,
    )
    .await?;
    let mut req = json!({"scorerId":"judge","scoreSource":"offline","aggregation":"sum","filters":{"source":"offline","timestamp":{"end":"2026-02-10T00:00:00.123999Z"}}});
    assert_eq!(aggregate(&router, req.clone()).await?, json!({"value":2}));
    req["filters"]["timestamp"]["end"] = json!("2026-02-10T00:00:00.124Z");
    assert_eq!(aggregate(&router, req.clone()).await?, json!({"value":7}));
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
        req["filters"]["timestamp"]["end"] = input;
        assert_eq!(
            send(&router, Body::from(req.to_string()), None).await?,
            (status, expected)
        );
    }
    Ok(())
}

#[tokio::test]
async fn cancelling_a_blocked_aggregate_leaves_shared_pool_usable_for_writes_and_reads()
-> TestResult<()> {
    let f = Fixture::start().await?;
    let _saturation = DELIBERATE_ADMISSION_SATURATION.write().await;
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
    let request = json!({"scorerId":"judge","aggregation":"sum"});
    {
        let mut pending = std::pin::pin!(aggregate(&router, request.clone()));
        tokio::select! {
            result = &mut pending => return Err(format!("aggregate finished before lock: {result:?}").into()),
            blocked = wait_for_score_block(&f.pool, blocker_pid) => blocked?,
        }
    }
    blocker.rollback().await?;
    timeout(
        LIMIT,
        sqlx::query("CREATE TABLE score_cancellation_probe (value integer)").execute(&pool),
    )
    .await??;
    let visible: bool =
        sqlx::query_scalar("SELECT to_regclass('score_cancellation_probe') IS NOT NULL")
            .fetch_one(&f.pool)
            .await?;
    assert!(visible, "shared pool left a write in an open transaction");
    f.event("score", "after-cancel", "2026-02-10T10:00:00Z", score(2.0))
        .await?;
    assert_eq!(aggregate(&router, request).await?, json!({"value":2}));
    Ok(())
}

#[tokio::test]
async fn percentiles_interpolate_scoped_scores_in_sparse_epoch_buckets() -> TestResult<()> {
    let f = Fixture::start().await?;
    for (id, timestamp, value) in [
        ("first", "2026-02-10T10:00:51Z", 2.0),
        ("second", "2026-02-10T10:04:59Z", 10.0),
        ("late", "2026-02-10T10:10:01Z", 6.0),
    ] {
        f.event("score", id, timestamp, score(value)).await?;
    }
    let mut foreign = score(100.0);
    foreign["organizationId"] = json!("peer");
    f.event("score", "foreign", "2026-02-10T10:04:00Z", foreign)
        .await?;
    let mut other_source = score(1_000.0);
    other_source["scoreSource"] = json!("other");
    f.event("score", "other", "2026-02-10T10:04:00Z", other_source)
        .await?;
    let query = json!({"scorerId":"judge","percentiles":[0.75,0.25,0.75],"interval":"5m"});
    let path = format!("{PERCENTILES}?scoreSource=offline");
    let (status, result) = send_request(
        &f.router(true),
        &path,
        "application/json",
        Body::from(query.to_string()),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{result}");
    let points = |first| json!([{"timestamp":"2026-02-10T10:00:00.000Z","value":first},{"timestamp":"2026-02-10T10:10:00.000Z","value":6}]);
    assert_eq!(
        result,
        json!({"series":[{"percentile":0.75,"points":points(8)},{"percentile":0.25,"points":points(4)},{"percentile":0.75,"points":points(8)}]})
    );
    let (status, result) = send_request(&f.router(true), &path, "application/json", Body::from(json!({"scorerId":"judge","scoreSource":"missing","percentiles":[0.25],"interval":"5m"}).to_string()), None).await?;
    assert_eq!(status, StatusCode::OK, "{result}");
    assert_eq!(result, json!({"series":[{"percentile":0.25,"points":[]}]}));
    Ok(())
}

async fn wait_for_score_block(pool: &PgPool, blocker_pid: i32) -> TestResult<()> {
    timeout(Duration::from_secs(3), async {
        loop {
            let blocked: bool = sqlx::query_scalar(
                "SELECT EXISTS (SELECT 1 FROM pg_stat_activity WHERE $1 = ANY(pg_blocking_pids(pid)) AND query LIKE '%scarlett_observability_events%')",
            ).bind(blocker_pid).fetch_one(pool).await?;
            if blocked {
                break Ok::<(), sqlx::Error>(());
            }
            tokio::task::yield_now().await;
        }
    }).await??;
    Ok(())
}
