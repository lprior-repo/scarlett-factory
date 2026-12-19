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

const PATH: &str = "/api/observability/feedback/percentiles";
const LIMIT: Duration = Duration::from_secs(8);
const INTERVAL_ISSUE: &str = "Invalid option: expected one of \"1m\"|\"5m\"|\"15m\"|\"1h\"|\"1d\"";
const DOMAIN_UNAVAILABLE: &str = "Observability storage domain is not available";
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

async fn send(router: &Router, raw: Body) -> TestResult<(StatusCode, Value)> {
    let request = Request::builder()
        .method(Method::POST)
        .uri(PATH)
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

async fn percentiles(router: &Router, body: Value) -> TestResult<Value> {
    let (status, result) = send(router, Body::from(body.to_string())).await?;
    assert_eq!(status, StatusCode::OK, "{body} -> {result}");
    Ok(result)
}

fn feedback(value: Value) -> Value {
    json!({"feedbackType":"rating", "feedbackSource":"offline", "executionSource":"offline", "value":value, "tags":["release"]})
}

#[tokio::test]
async fn percentile_series_bucket_by_interval_preserve_input_order_and_serialization()
-> TestResult<()> {
    let _serial = SERIAL.lock().await;
    let f = Fixture::start().await?;
    let router = f.router(true);
    for (id, timestamp, value) in [
        ("a", "2026-02-10T10:00:00Z", 1.0),
        ("b", "2026-02-10T10:30:00Z", 2.0),
        ("c", "2026-02-10T10:45:00Z", 3.0),
        ("d", "2026-02-10T10:50:00Z", 4.0),
        ("e", "2026-02-10T11:10:00Z", 10.0),
        ("f", "2026-02-10T11:20:00Z", 20.0),
    ] {
        f.event("feedback", id, timestamp, feedback(json!(value)))
            .await?;
    }
    let result = percentiles(
        &router,
        json!({"feedbackType":"rating","percentiles":[0.5,1],"interval":"1h"}),
    )
    .await?;
    assert_eq!(
        result,
        json!({"series":[
            {"percentile":0.5,"points":[
                {"timestamp":"2026-02-10T10:00:00.000Z","value":2.5},
                {"timestamp":"2026-02-10T11:00:00.000Z","value":15}
            ]},
            {"percentile":1,"points":[
                {"timestamp":"2026-02-10T10:00:00.000Z","value":4},
                {"timestamp":"2026-02-10T11:00:00.000Z","value":20}
            ]}
        ]})
    );
    Ok(())
}

#[tokio::test]
async fn numeric_only_gate_excludes_string_null_and_boolean_values() -> TestResult<()> {
    let _serial = SERIAL.lock().await;
    let f = Fixture::start().await?;
    let router = f.router(true);
    let time = "2026-02-10T10:00:00Z";
    f.event("feedback", "num-1", time, feedback(json!(2.0)))
        .await?;
    f.event("feedback", "string", time, feedback(json!("three")))
        .await?;
    f.event("feedback", "num-2", time, feedback(json!(4.0)))
        .await?;
    f.event("feedback", "null-value", time, feedback(Value::Null))
        .await?;
    f.event("feedback", "bool-value", time, feedback(json!(true)))
        .await?;
    let result = percentiles(
        &router,
        json!({"feedbackType":"rating","percentiles":[0.5,1],"interval":"1d"}),
    )
    .await?;
    assert_eq!(
        result,
        json!({"series":[
            {"percentile":0.5,"points":[
                {"timestamp":"2026-02-10T00:00:00.000Z","value":3}
            ]},
            {"percentile":1,"points":[
                {"timestamp":"2026-02-10T00:00:00.000Z","value":4}
            ]}
        ]})
    );
    Ok(())
}

#[tokio::test]
async fn filters_combine_timestamp_range_tags_and_review_status_default() -> TestResult<()> {
    let _serial = SERIAL.lock().await;
    let f = Fixture::start().await?;
    let router = f.router(true);
    f.event(
        "feedback",
        "in-range",
        "2026-02-10T10:00:00Z",
        feedback(json!(5.0)),
    )
    .await?;
    f.event(
        "feedback",
        "out-range",
        "2026-02-10T12:00:00Z",
        feedback(json!(50.0)),
    )
    .await?;
    let mut no_tag = feedback(json!(7.0));
    no_tag["tags"] = json!(["beta"]);
    f.event("feedback", "no-tag", "2026-02-10T10:10:00Z", no_tag)
        .await?;
    let mut reviewed = feedback(json!(9.0));
    reviewed["reviewStatus"] = json!("reviewed");
    f.event("feedback", "reviewed", "2026-02-10T10:20:00Z", reviewed)
        .await?;
    let result = percentiles(
        &router,
        json!({
            "feedbackType":"rating",
            "percentiles":[0.5,1],
            "interval":"1h",
            "filters":{
                "timestamp":{"start":"2026-02-10T09:00:00Z","end":"2026-02-10T11:00:00Z"},
                "tags":["release"],
                "reviewStatus":"needs-review"
            }
        }),
    )
    .await?;
    assert_eq!(
        result,
        json!({"series":[
            {"percentile":0.5,"points":[
                {"timestamp":"2026-02-10T10:00:00.000Z","value":5}
            ]},
            {"percentile":1,"points":[
                {"timestamp":"2026-02-10T10:00:00.000Z","value":5}
            ]}
        ]})
    );
    Ok(())
}

#[tokio::test]
async fn feedback_source_identity_coalesces_legacy_source_key() -> TestResult<()> {
    let _serial = SERIAL.lock().await;
    let f = Fixture::start().await?;
    let router = f.router(true);
    let time = "2026-02-10T10:00:00Z";
    f.event("feedback", "direct", time, feedback(json!(3.0)))
        .await?;
    let mut legacy = feedback(json!(8.0));
    legacy.as_object_mut().unwrap().remove("feedbackSource");
    legacy["source"] = json!("offline");
    f.event("feedback", "legacy", time, legacy).await?;
    let mut other = feedback(json!(100.0));
    other["feedbackSource"] = json!("online");
    f.event("feedback", "other", time, other).await?;
    let result = percentiles(
        &router,
        json!({"feedbackType":"rating","feedbackSource":"offline","percentiles":[1],"interval":"1d"}),
    )
    .await?;
    assert_eq!(
        result,
        json!({"series":[
            {"percentile":1,"points":[
                {"timestamp":"2026-02-10T00:00:00.000Z","value":8}
            ]}
        ]})
    );
    Ok(())
}

#[tokio::test]
async fn filters_feedback_type_array_intersects_top_level_identity() -> TestResult<()> {
    let _serial = SERIAL.lock().await;
    let f = Fixture::start().await?;
    let router = f.router(true);
    let time = "2026-02-10T10:00:00Z";
    f.event("feedback", "rating-1", time, feedback(json!(1.0)))
        .await?;
    f.event("feedback", "rating-2", time, feedback(json!(3.0)))
        .await?;
    let mut thumbs = feedback(json!(50.0));
    thumbs["feedbackType"] = json!("thumbs");
    f.event("feedback", "thumbs", time, thumbs).await?;
    let result = percentiles(
        &router,
        json!({
            "feedbackType":"rating",
            "percentiles":[0.5],
            "interval":"1d",
            "filters":{"feedbackType":["rating","thumbs"]}
        }),
    )
    .await?;
    assert_eq!(
        result,
        json!({"series":[
            {"percentile":0.5,"points":[
                {"timestamp":"2026-02-10T00:00:00.000Z","value":2}
            ]}
        ]})
    );
    Ok(())
}

#[tokio::test]
async fn validation_issues_follow_feedback_schema_order_and_bounds() -> TestResult<()> {
    let _serial = SERIAL.lock().await;
    let f = Fixture::start().await?;
    let router = f.router(true);
    let (status, result) = send(&router, Body::from("{}")).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{result}");
    assert_eq!(
        result,
        json!({"error":"Invalid request body","issues":[
            {"field":"feedbackType","message":"Invalid input: expected string, received undefined"},
            {"field":"percentiles","message":"Invalid input: expected array, received undefined"},
            {"field":"interval","message":INTERVAL_ISSUE}
        ]})
    );
    let cases: Vec<(Value, Value)> = vec![
        (
            json!({"feedbackType":"rating","percentiles":[],"interval":"1h"}),
            json!({"field":"percentiles","message":"Too small: expected array to have >=1 items"}),
        ),
        (
            json!({"feedbackType":"rating","percentiles":[0.5,2],"interval":"1h"}),
            json!({"field":"percentiles.1","message":"Too big: expected number to be <=1"}),
        ),
        (
            json!({"feedbackType":"rating","percentiles":[-0.1],"interval":"1h"}),
            json!({"field":"percentiles.0","message":"Too small: expected number to be >=0"}),
        ),
        (
            json!({"feedbackType":"rating","percentiles":["x"],"interval":"1h"}),
            json!({"field":"percentiles.0","message":"Invalid input: expected number, received string"}),
        ),
        (
            json!({"feedbackType":5,"percentiles":[0.5],"interval":"1h"}),
            json!({"field":"feedbackType","message":"Invalid input: expected string, received number"}),
        ),
        (
            json!({"feedbackType":"rating","percentiles":[0.5],"interval":"2h"}),
            json!({"field":"interval","message":INTERVAL_ISSUE}),
        ),
        (
            json!({"feedbackType":"rating","percentiles":[0.5],"interval":"1h","filters":"nope"}),
            json!({"field":"filters","message":"Invalid input: expected object, received string"}),
        ),
        (
            json!({"feedbackType":"rating","percentiles":[0.5],"interval":"1h","filters":{"reviewStatus":"archived"}}),
            json!({"field":"filters.reviewStatus","message":"Invalid option: expected one of \"needs-review\"|\"reviewed\""}),
        ),
    ];
    for (body, issue) in cases {
        let (status, result) = send(&router, Body::from(body.to_string())).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body} -> {result}");
        let issues = result["issues"]
            .as_array()
            .unwrap_or_else(|| panic!("missing issues in {result}"));
        assert_eq!(issues.len(), 1, "{body} -> {result}");
        assert_eq!(issues[0], issue, "{body}");
    }
    Ok(())
}

#[tokio::test]
async fn empty_matching_set_yields_empty_points_per_percentile() -> TestResult<()> {
    let _serial = SERIAL.lock().await;
    let f = Fixture::start().await?;
    let router = f.router(true);
    let mut thumbs = feedback(json!(9.0));
    thumbs["feedbackType"] = json!("thumbs");
    f.event("feedback", "other-type", "2026-02-10T10:00:00Z", thumbs)
        .await?;
    let result = percentiles(
        &router,
        json!({"feedbackType":"rating","percentiles":[0.5,1],"interval":"1d"}),
    )
    .await?;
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
async fn disabled_store_reports_501_after_validation_passes() -> TestResult<()> {
    let _serial = SERIAL.lock().await;
    let f = Fixture::start().await?;
    let router = f.router(false);
    let (status, result) = send(
        &router,
        Body::from(
            json!({"feedbackType":"rating","percentiles":[0.5],"interval":"1h"}).to_string(),
        ),
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_IMPLEMENTED, "{result}");
    assert_eq!(result, json!({"error":DOMAIN_UNAVAILABLE}));
    let (status, result) = send(&router, Body::from("{}")).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{result}");
    Ok(())
}
