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

const PATH: &str = "/api/observability/scores/aggregate";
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

async fn send(router: &Router, raw: Body, origin: Option<&str>) -> TestResult<(StatusCode, Value)> {
    let request = Request::builder()
        .method(Method::POST)
        .uri(PATH)
        .header(header::HOST, "localhost")
        .header(header::CONTENT_TYPE, "application/json");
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
