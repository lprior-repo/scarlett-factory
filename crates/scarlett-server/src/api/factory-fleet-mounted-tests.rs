use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode, header};
use replay_db_rs::{ReplayDb, ToolPaths};
use scarlett_core::fleet::{FleetPolicy, ResourceBudget};
use serde_json::Value;
use tower::ServiceExt;

use crate::units::{DispatchRuntime, Original, router};

const PATH: &str = "/api/factory/fleet/status";

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

async fn mounted() -> TestResult<(axum::Router, ReplayDb)> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let storage = crate::units::factory_scarlett_api_agent_controller::test_support::storage_at(&db.url());
    crate::fresh_schema::ensure_public_schema(&mut *storage.pool.acquire().await?).await?;
    let policy = FleetPolicy::new(400, 99, ResourceBudget::UNLIMITED)?;
    scarlett_runtime::pg::fleet::ensure_fleet_schema_in(&storage.pool, "public", policy).await?;
    let (_, shutdown) = tokio::sync::watch::channel(false);
    let runtime = DispatchRuntime::new(storage.pool.clone(), shutdown);
    let app = router(
        storage.clone(),
        Default::default(),
        Default::default(),
        Original::Disabled,
        runtime,
    );
    Ok((app, db))
}

async fn send(app: &axum::Router, host: &str, origin: Option<&str>) -> TestResult<(StatusCode, Value)> {
    let mut builder = Request::builder()
        .uri(PATH)
        .header(header::HOST, host)
        .header(header::ACCEPT, "application/json");
    if let Some(origin) = origin {
        builder = builder.header(header::ORIGIN, origin);
    }
    let response = app.clone().oneshot(builder.body(Body::empty())?).await?;
    let status = response.status();
    let body = to_bytes(response.into_body(), 1_048_576).await?;
    let value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    Ok((status, value))
}

#[tokio::test]
async fn mounted_fleet_status_returns_ledger_snapshot_and_requires_authenticated_host() -> TestResult {
    let (app, db) = mounted().await?;
    let (status, body) = send(&app, "localhost:4111", None).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    for field in [
        "scope",
        "observationComplete",
        "actualRunning",
        "ledgerRunning",
        "reservedSlots",
        "parked",
        "drift",
        "oldestQueueAgeMs",
        "capacity",
        "availableSlots",
        "blockers",
        "throughputPerMinute",
        "throughput",
        "runningAuto",
        "runningSolLow",
        "reservedAuto",
        "reservedSolLow",
        "solLowTargetMax",
        "solLowRatioDrift",
        "solLowAutoRatio",
        "policy",
        "intake",
    ] {
        assert!(body.get(field).is_some(), "missing {field}: {body}");
    }
    assert_eq!(body["scope"], "global");
    assert_eq!(body["observationComplete"], false);
    assert!(body["ledgerRunning"].is_number());
    assert_eq!(body["actualRunning"], Value::Null);
    assert_eq!(body["drift"], Value::Null);
    assert!(body["blockers"].is_array());
    assert!(body["throughput"]["windowMs"].is_number());
    assert!(body["throughput"]["windowComplete"].is_boolean());
    assert!(body["throughput"]["completionSuccesses"].is_number());
    assert!(body["throughput"]["replenishmentDelaySamples"].is_number());
    assert!(body["throughput"]["replenishmentDelayComplete"].is_boolean());
    assert_eq!(body["throughput"]["verifiedShipments"], Value::Null);
    assert_eq!(body["throughput"]["verifiedShipmentsPerMinute"], Value::Null);
    assert!(body["intake"]["paused"].is_boolean());
    let (status, body) = send(&app, "example.com", None).await?;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "{body}");
    let (status, body) = send(&app, "localhost:4111", Some("https://example.com")).await?;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "{body}");
    db.stop().await?;
    Ok(())
}
