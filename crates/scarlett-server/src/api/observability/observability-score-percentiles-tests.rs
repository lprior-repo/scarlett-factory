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

const PATH: &str = "/api/observability/scores/percentiles";
const LIMIT: Duration = Duration::from_secs(8);
type TestResult<T> = Result<T, Box<dyn Error>>;
// The endpoint has two process-wide admission permits; independently seeded
// fixtures must not consume another test's permit while it holds database
// locks, and the intentional contention test must never overlap ordinary runs.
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

async fn send_with_retry_after(
    router: &Router,
    raw: Body,
) -> TestResult<(StatusCode, Value, Option<String>)> {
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
    let retry_after = response
        .headers()
        .get(header::RETRY_AFTER)
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned);
    let bytes = timeout(LIMIT, to_bytes(response.into_body(), 64 * 1024)).await??;
    let value = serde_json::from_slice(&bytes)
        .map_err(|err| format!("{status}: {err}: {}", String::from_utf8_lossy(&bytes)))?;
    Ok((status, value, retry_after))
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

fn score(score: f64) -> Value {
    json!({"scorerId":"judge", "scoreSource":"offline", "executionSource":"offline", "score":score, "tags":["release","review"], "metadata":{"detail":{"ok":true},"nullable":null}})
}

fn request(percentiles: Value, interval: Value) -> Value {
    json!({"scorerId":"judge","percentiles":percentiles,"interval":interval})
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
        f.event("score", id, timestamp, score(value)).await?;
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
    let mut other = score(9.0);
    other["scorerId"] = json!("different-scorer");
    f.event("score", "other", "2026-02-10T10:00:00Z", other)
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
            {"field":"scorerId","message":"Invalid input: expected string, received undefined"},
            {"field":"percentiles","message":"Invalid input: expected array, received undefined"},
            {"field":"interval","message":"Invalid option: expected one of \"1m\"|\"5m\"|\"15m\"|\"1h\"|\"1d\""}
        ]})
    );
    let cases: Vec<(Value, Value)> = vec![
        (
            json!({"scorerId":"judge","percentiles":[],"interval":"1h"}),
            json!({"field":"percentiles","message":"Too small: expected array to have >=1 items"}),
        ),
        (
            json!({"scorerId":"judge","percentiles":[0.5,2],"interval":"1h"}),
            json!({"field":"percentiles.1","message":"Too big: expected number to be <=1"}),
        ),
        (
            json!({"scorerId":"judge","percentiles":[-0.1],"interval":"1h"}),
            json!({"field":"percentiles.0","message":"Too small: expected number to be >=0"}),
        ),
        (
            json!({"scorerId":"judge","percentiles":["x"],"interval":"1h"}),
            json!({"field":"percentiles.0","message":"Invalid input: expected number, received string"}),
        ),
        (
            json!({"scorerId":3,"percentiles":[0.5],"interval":"1h"}),
            json!({"field":"scorerId","message":"Invalid input: expected string, received number"}),
        ),
        (
            json!({"scorerId":"judge","percentiles":0.5,"interval":"1h"}),
            json!({"field":"percentiles","message":"Invalid input: expected array, received number"}),
        ),
        (
            json!({"scorerId":"judge","percentiles":[0.5],"interval":"1w"}),
            json!({"field":"interval","message":"Invalid option: expected one of \"1m\"|\"5m\"|\"15m\"|\"1h\"|\"1d\""}),
        ),
        (
            json!({"scorerId":"judge","percentiles":[0.5],"interval":7}),
            json!({"field":"interval","message":"Invalid option: expected one of \"1m\"|\"5m\"|\"15m\"|\"1h\"|\"1d\""}),
        ),
        (
            json!({"scorerId":"judge","percentiles":[0.5],"interval":"1h","scoreSource":5}),
            json!({"field":"scoreSource","message":"Invalid input: expected string, received number"}),
        ),
        (
            json!({"scorerId":"judge","percentiles":[0.5],"interval":"1h","filters":"str"}),
            json!({"field":"filters","message":"Invalid input: expected object, received string"}),
        ),
        (
            json!({"scorerId":"judge","percentiles":[0.5],"interval":"1h","filters":{"timestamp":{"start":8_640_000_000_000_001_i64}}}),
            json!({"field":"filters.timestamp.start","message":"Invalid input: expected date, received Date"}),
        ),
        (
            json!({"scorerId":"judge","percentiles":[0.5],"interval":"1h","filters":{"timestamp":{"start":{"toString":"x"}}}}),
            json!({"field":"filters.timestamp.start","message":"Invalid input: expected date, received object"}),
        ),
        (
            json!({"scorerId":"judge","percentiles":[0.5],"interval":"1h","filters":{"timestamp":{"start":{}}}}),
            json!({"field":"filters.timestamp.start","message":"Invalid input: expected date, received Date"}),
        ),
        (
            json!({"scorerId":"judge","percentiles":[0.5],"interval":"1h","filters":{"timestamp":{"start":[{"toString":"x"}]}}}),
            json!({"field":"filters.timestamp.start","message":"Invalid input: expected date, received array"}),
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
        r#"{"scorerId":3,"percentiles":[0.5],"interval":"1h"}"#,
        r#"{"scorerId":"judge","percentiles":[2],"interval":"1h"}"#,
        r#"{"scorerId":"judge","percentiles":[0.5],"interval":"1h","filters":{"timestamp":{"start":8640000000000001}}}"#,
    ] {
        let (status, result) = send(&router, Body::from(body), None).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body} -> {result}");
        assert_eq!(result["error"], "Invalid request body");
    }
    let valid = r#"{"scorerId":"judge","percentiles":[0.5],"interval":"1h"}"#;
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
async fn validated_percentiles_body_wins_over_query_and_repeated_source_binds_array_text()
-> TestResult<()> {
    let f = Fixture::start().await?;
    let router = f.router(true);
    let when = "2026-02-10T10:00:00Z";
    f.event("score", "offline", when, score(9.0)).await?;
    let mut manual = score(2.0);
    manual["scoreSource"] = json!("manual");
    f.event("score", "manual", when, manual).await?;
    let path = format!("{PATH}?scoreSource=manual&scorerId=wrong&interval=5m");
    let base = json!({"scorerId":"judge","percentiles":[1],"interval":"1h"});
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
        json!({"series":[{"percentile":1,"points":[{"timestamp":"2026-02-10T10:00:00.000Z","value":2}]}]})
    );

    let mut with_source = base.clone();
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
    assert_eq!(
        result,
        json!({"series":[{"percentile":1,"points":[{"timestamp":"2026-02-10T10:00:00.000Z","value":9}]}]})
    );

    let (status, result) = send_request(
        &router,
        &path,
        "application/json",
        Body::from(r#"{"percentiles":[1],"interval":"1h"}"#),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{result}");
    assert_eq!(
        result,
        json!({"error":"Invalid request body","issues":[{"field":"scorerId","message":"Invalid input: expected string, received undefined"}]})
    );

    for (id, value, source) in [
        ("array", 7.0, r#"{"manual","human review"}"#),
        ("single", 3.0, "manual"),
        ("other", 9.0, "human review"),
    ] {
        let mut payload = score(value);
        payload["scoreSource"] = json!(source);
        f.event("score", id, when, payload).await?;
    }
    let (status, result) = send_request(
        &router,
        &format!("{PATH}?scoreSource=manual&scoreSource=human%20review"),
        "application/json",
        Body::from(r#"{"scorerId":"judge","percentiles":[1],"interval":"1h"}"#),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{result}");
    assert_eq!(
        result,
        json!({"series":[{"percentile":1,"points":[{"timestamp":"2026-02-10T10:00:00.000Z","value":7}]}]})
    );
    Ok(())
}

#[tokio::test]
async fn filters_scope_percentiles_to_tags_metadata_scorer_source_and_bounds() -> TestResult<()> {
    let f = Fixture::start().await?;
    let router = f.router(true);
    for (id, timestamp, payload) in [
        ("a", "2026-02-10T10:00:00Z", score(2.0)),
        ("b", "2026-02-10T10:30:00Z", score(4.0)),
        (
            "c",
            "2026-02-10T10:15:00Z",
            json!({"scorerId":"judge","scoreSource":"offline","executionSource":"offline","score":100.0,"tags":["release"],"metadata":{"detail":{"ok":true},"nullable":null}}),
        ),
        (
            "d",
            "2026-02-10T10:20:00Z",
            json!({"scorerId":"judge","scoreSource":"offline","executionSource":"offline","score":100.0,"tags":["release","review"],"metadata":{"detail":{"ok":false},"nullable":null}}),
        ),
        (
            "e",
            "2026-02-10T10:25:00Z",
            json!({"scorerId":"other-judge","scoreSource":"offline","executionSource":"offline","score":100.0,"tags":["release","review"],"metadata":{"detail":{"ok":true},"nullable":null}}),
        ),
        (
            "f",
            "2026-02-10T10:35:00Z",
            json!({"scorerId":"judge","scoreSource":"offline","executionSource":"other-source","score":100.0,"tags":["release","review"],"metadata":{"detail":{"ok":true},"nullable":null}}),
        ),
    ] {
        f.event("score", id, timestamp, payload).await?;
    }
    let result = percentiles(
        &router,
        json!({"scorerId":"judge","percentiles":[0,0.5,1],"interval":"1h","filters":{
            "scorerId":"judge","source":"offline","tags":["release","review"],"metadata":{"detail":{"ok":true},"nullable":null}
        }}),
    )
    .await?;
    assert_eq!(
        result,
        json!({"series":[
            {"percentile":0,"points":[{"timestamp":"2026-02-10T10:00:00.000Z","value":2}]},
            {"percentile":0.5,"points":[{"timestamp":"2026-02-10T10:00:00.000Z","value":3}]},
            {"percentile":1,"points":[{"timestamp":"2026-02-10T10:00:00.000Z","value":4}]}
        ]})
    );
    Ok(())
}

#[tokio::test]
async fn parent_entity_filter_keeps_percentiles_within_the_related_scores() -> TestResult<()> {
    let f = Fixture::start().await?;
    let router = f.router(true);
    for (id, parent, value) in [
        ("related-a", "job-17", 2.0),
        ("related-b", "job-17", 4.0),
        ("unrelated", "job-18", 100.0),
    ] {
        let mut payload = score(value);
        payload["parentEntityName"] = json!(parent);
        f.event("score", id, "2026-02-10T10:00:00Z", payload)
            .await?;
    }

    let result = percentiles(
        &router,
        json!({"scorerId":"judge","percentiles":[0.5,1],"interval":"1h","filters":{"parentEntityName":"job-17"}}),
    )
    .await?;
    assert_eq!(
        result,
        json!({"series":[
            {"percentile":0.5,"points":[{"timestamp":"2026-02-10T10:00:00.000Z","value":3}]},
            {"percentile":1,"points":[{"timestamp":"2026-02-10T10:00:00.000Z","value":4}]}
        ]})
    );
    Ok(())
}

#[tokio::test]
async fn multipart_percentile_uses_last_field_and_decodes_json_filters() -> TestResult<()> {
    let f = Fixture::start().await?;
    let router = f.router(true);
    f.event("score", "selected", "2026-02-10T10:00:00Z", score(2.0))
        .await?;
    f.event("score", "outside", "2026-02-09T10:00:00Z", score(9.0))
        .await?;
    let raw = concat!(
        "--score-percentiles\r\nContent-Disposition: form-data; name=\"scorerId\"\r\n\r\nother\r\n",
        "--score-percentiles\r\nContent-Disposition: form-data; name=\"scorerId\"\r\n\r\njudge\r\n",
        "--score-percentiles\r\nContent-Disposition: form-data; name=\"percentiles\"\r\n\r\n[1]\r\n",
        "--score-percentiles\r\nContent-Disposition: form-data; name=\"interval\"\r\n\r\n1h\r\n",
        "--score-percentiles\r\nContent-Disposition: form-data; name=\"filters\"\r\n\r\n",
        "{\"timestamp\":{\"start\":\"2026-02-10T00:00:00Z\"}}\r\n--score-percentiles--\r\n"
    );
    let (status, result) = send_request(
        &router,
        PATH,
        "multipart/form-data; boundary=\"score-percentiles\"",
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

#[tokio::test]
async fn timestamp_coercion_accepts_older_date_and_rejects_submillisecond_midnight()
-> TestResult<()> {
    let f = Fixture::start().await?;
    let router = f.router(true);
    f.event("score", "prior", "2026-02-09T23:59:59.999Z", score(9.0))
        .await?;
    f.event("score", "matching", "2026-02-10T00:00:00Z", score(2.0))
        .await?;
    // Explicit GMT bounds coerce through the shared grammar and include the
    // midnight row inclusively.
    let explicit = json!({"scorerId":"judge","percentiles":[1],"interval":"1d","filters":{"timestamp":{"start":"2026-02-10T00:00:00.000Z"}}});
    assert_eq!(
        percentiles(&router, explicit).await?,
        json!({"series":[{"percentile":1,"points":[{"timestamp":"2026-02-10T00:00:00.000Z","value":2}]}]})
    );
    // A parseable string element joins through the same array coercion.
    let older_data = json!({"scorerId":"judge","percentiles":[1],"interval":"1d","filters":{"timestamp":{"start":["2026-02-10T00:00:00Z"]}}});
    assert_eq!(
        percentiles(&router, older_data).await?,
        json!({"series":[{"percentile":1,"points":[{"timestamp":"2026-02-10T00:00:00.000Z","value":2}]}]})
    );
    let invalid = json!({"scorerId":"judge","percentiles":[1],"interval":"1d","filters":{"timestamp":{"start":"2026-02-10T24:00:00.0001Z"}}});
    let (status, result) = send(&router, Body::from(invalid.to_string()), None).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{result}");
    assert_eq!(
        result,
        json!({"error":"Invalid request body","issues":[{"field":"filters.timestamp.start","message":"Invalid input: expected date, received Date"}]})
    );
    Ok(())
}

#[tokio::test]
async fn duplicate_percentile_inputs_keep_input_order_and_both_entries() -> TestResult<()> {
    let f = Fixture::start().await?;
    let router = f.router(true);
    f.event("score", "a", "2026-02-10T10:00:00Z", score(1.0))
        .await?;
    f.event("score", "b", "2026-02-10T10:30:00Z", score(3.0))
        .await?;
    // [0.5, 0.25, 0.5] over {1, 3}: p50=2, p25=1.5, p50=2. The repeated 0.5 must
    // appear twice in input order, each with identical points.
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
    // 29 hourly buckets span two days. MAX_TOTAL_POINTS=100_000 with 4096
    // percentiles gives max_buckets = 24, so the LIMIT 25 returns 25 rows > 24 and
    // fetch must fail explicitly with a 503 resource failure rather than truncate.
    for index in 0..29 {
        let hour = index % 24;
        let day = 10 + index / 24;
        f.event(
            "score",
            &format!("b{index}"),
            &format!("2026-02-{day:02}T{hour:02}:00:00Z"),
            score(index as f64 + 1.0),
        )
        .await?;
    }
    let percentiles = vec![0.5; 4096];
    let body = json!({"scorerId":"judge","percentiles":percentiles,"interval":"1h"});
    let (status, result) = send(&router, Body::from(body.to_string()), None).await?;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{result}");
    assert_eq!(
        result,
        json!({"error":"Score percentiles result exceeds the response budget"})
    );
    Ok(())
}

#[tokio::test]
async fn queued_admission_returns_retry_after_when_deadline_expires() -> TestResult<()> {
    let f = Fixture::start().await?;
    let _saturation = super::observability_score_aggregate_tests::DELIBERATE_ADMISSION_SATURATION
        .write()
        .await;
    let router = f.router(true);
    let body = r#"{"scorerId":"judge","percentiles":[0.5],"interval":"1h"}"#;
    use crate::units::observability_analytics::{
        OBSERVABILITY_ADMISSION, OBSERVABILITY_ADMISSION_LIMIT,
    };
    let permits = OBSERVABILITY_ADMISSION
        .acquire_many(OBSERVABILITY_ADMISSION_LIMIT as u32)
        .await?;
    tokio::time::pause();
    let queued = send_with_retry_after(&router, Body::from(body));
    tokio::pin!(queued);
    assert!(futures_util::poll!(&mut queued).is_pending());
    tokio::time::advance(std::time::Duration::from_secs(5)).await;
    let result = queued.await;
    tokio::time::resume();
    let (status, result, retry_after) = result?;
    drop(permits);
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{result}");
    assert_eq!(retry_after.as_deref(), Some("1"));
    assert_eq!(result, json!({"error":"Score percentiles is busy"}));
    Ok(())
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
    let request = json!({"scorerId":"judge","percentiles":[0.5],"interval":"1h"});
    {
        let mut pending = std::pin::pin!(percentiles(&router, request.clone()));
        tokio::select! {
            result = &mut pending => return Err(format!("percentile finished before lock: {result:?}").into()),
            blocked = wait_for_score_block(&f.pool, blocker_pid, 1) => blocked?,
        }
    }
    blocker.rollback().await?;
    timeout(
        LIMIT,
        sqlx::query("CREATE TABLE score_percentile_cancel_probe (value integer)").execute(&pool),
    )
    .await??;
    let visible: bool =
        sqlx::query_scalar("SELECT to_regclass('score_percentile_cancel_probe') IS NOT NULL")
            .fetch_one(&f.pool)
            .await?;
    assert!(visible, "shared pool left a write in an open transaction");
    f.event("score", "after-cancel", "2026-02-10T10:00:00Z", score(2.0))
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
    // Pinned percentilesSchema imposes no count cap; the native bound is an
    // explicit 503 resource failure after valid schema, never a fake 400 issue.
    let body = json!({"scorerId":"judge","percentiles":vec![0.5; 4097],"interval":"1h"});
    let (status, result) = send(&router, Body::from(body.to_string()), None).await?;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{result}");
    assert_eq!(
        result,
        json!({"error":"Score percentiles resource limit exceeded: too many percentiles"})
    );
    // Exactly at the cap passes the guard and reaches storage: the empty scope
    // keeps one empty point list per requested percentile. The 4096-series
    // response exceeds the shared 64KB probe cap, so decode with a larger one.
    let body = json!({"scorerId":"judge","percentiles":vec![0.5; 4096],"interval":"1h"});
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
    // Older writers stored only the deprecated `source` field.
    f.event(
        "score",
        "legacy-exec",
        "2026-02-10T10:00:00Z",
        json!({"scorerId":"judge","source":"review","score":2.0}),
    )
    .await?;
    f.event(
        "score",
        "legacy-score",
        "2026-02-10T10:05:00Z",
        json!({"scorerId":"judge","source":"offline","score":4.0}),
    )
    .await?;
    // filters.executionSource resolves through COALESCE(executionSource, source).
    let result = percentiles(
        &router,
        json!({"scorerId":"judge","percentiles":[1],"interval":"1d","filters":{"executionSource":"review"}}),
    )
    .await?;
    assert_eq!(
        result,
        json!({"series":[{"percentile":1,"points":[{"timestamp":"2026-02-10T00:00:00.000Z","value":2}]}]})
    );
    // Top-level scoreSource identity compares the promoted column too.
    let result = percentiles(
        &router,
        json!({"scorerId":"judge","scoreSource":"offline","percentiles":[1],"interval":"1d"}),
    )
    .await?;
    assert_eq!(
        result,
        json!({"series":[{"percentile":1,"points":[{"timestamp":"2026-02-10T00:00:00.000Z","value":4}]}]})
    );
    // Nested filters.scoreSource falls back to source like the pinned ?? chain.
    let result = percentiles(
        &router,
        json!({"scorerId":"judge","percentiles":[1],"interval":"1d","filters":{"scoreSource":"review"}}),
    )
    .await?;
    assert_eq!(
        result,
        json!({"series":[{"percentile":1,"points":[{"timestamp":"2026-02-10T00:00:00.000Z","value":2}]}]})
    );
    // An explicit executionSource wins over older source, matching pinned ?? order.
    f.event(
        "score",
        "explicit",
        "2026-02-10T10:10:00Z",
        json!({"scorerId":"judge","source":"reviewed","executionSource":"other","score":6.0}),
    )
    .await?;
    let result = percentiles(
        &router,
        json!({"scorerId":"judge","percentiles":[1],"interval":"1d","filters":{"executionSource":"review"}}),
    )
    .await?;
    assert_eq!(
        result,
        json!({"series":[{"percentile":1,"points":[{"timestamp":"2026-02-10T00:00:00.000Z","value":2}]}]})
    );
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
        f.event("score", id, timestamp, score(value)).await?;
    }
    let bounds = |start: Value, end: Value, start_exclusive: bool, end_exclusive: bool| {
        json!({"scorerId":"judge","percentiles":[0.5,1],"interval":"1d","filters":{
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
    // Pinned inclusive end is `timestamp <= bound` on the raw column: the
    // .123999 row sits above the .123 bound and stays excluded. Only exact
    // survives: p50=p100=1.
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
    // The schema coerces the bound to a JS Date first: an end of .123999Z binds
    // as .123Z and behaves identically to the exact-bound window above.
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
    // Inclusive start `>= bound` through inclusive end `<= .124Z` keeps all
    // three: p50=2, p100=3.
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
    // Exclusive start `> bound` drops the exact-bound row: {2,3}, p50=2.5,
    // p100=3.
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
    // Exclusive end `< .124Z` keeps exact and sub, drops above: {1,2},
    // p50=1.5, p100=2.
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
    // Start-only window: exclusive start .123999Z binds as .123Z, so `> .123Z`
    // keeps sub and above and drops exact: {2,3}, p50=2.5, p100=3.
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
    f.event("score", "row", "2026-02-10T10:00:00Z", score(2.0))
        .await?;
    // Years outside the pinned ISO domain surface the shared original_timestamp
    // public message through the 500 wrapper (matches SolScoreTimestampOracle).
    let cases = [
        (
            json!({"scorerId":"judge","percentiles":[1],"interval":"1d","filters":{"timestamp":{"start":"+010000-01-01T00:00:00.000Z"}}}),
            json!({"error":"time zone displacement out of range: \"+010000-01-01T00:00:00.000Z\""}),
        ),
        (
            json!({"scorerId":"judge","percentiles":[1],"interval":"1d","filters":{"timestamp":{"start":"-000015-01-01T00:00:00.000Z"}}}),
            json!({"error":"invalid input syntax for type timestamp with time zone: \"-000015-01-01T00:00:00.000Z\""}),
        ),
        (
            json!({"scorerId":"judge","percentiles":[1],"interval":"1d","filters":{"timestamp":{"end":"+275760-09-13T00:00:00.000Z"}}}),
            json!({"error":"time zone displacement out of range: \"+275760-09-13T00:00:00.000Z\""}),
        ),
        (
            json!({"scorerId":"judge","percentiles":[1],"interval":"1d","filters":{"timestamp":{"end":"-010000-01-01T00:00:00.000Z","endExclusive":true}}}),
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

async fn wait_for_score_block(pool: &PgPool, blocker_pid: i32, expected: i64) -> TestResult<()> {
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
