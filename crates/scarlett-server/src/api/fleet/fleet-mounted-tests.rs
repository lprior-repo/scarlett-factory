use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode, header};
use replay_db_rs::{ReplayDb, ToolPaths};
use scarlett_core::fleet::{FleetPolicy, ResourceBudget};
use serde_json::Value;
use tower::ServiceExt;

use crate::units::{DispatchRuntime, Original, router};

const PATH: &str = "/api/factory/fleet/status";
const PROJECT: &str = "a1000000-0000-4000-8000-000000000001";

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

async fn mounted(
    configured: bool,
    persisted_policy: bool,
) -> TestResult<(axum::Router, ReplayDb, Option<tempfile::TempDir>)> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let mut storage = crate::units::agent_controller::test_support::storage_at(&db.url());
    crate::fresh_schema::ensure_public_schema(&mut *storage.pool.acquire().await?).await?;
    sqlx::query("INSERT INTO projects (id, org_id, created_by, name, created_at, updated_at) VALUES ($1::uuid, 'local', 'local', 'Fleet test', now(), now())")
        .bind(PROJECT)
        .execute(&storage.pool)
        .await?;
    let mut config_root = None;
    if configured {
        let policy = FleetPolicy::new(400, 99, ResourceBudget::UNLIMITED)?;
        if persisted_policy {
            scarlett_runtime::pg::fleet::ensure_fleet_schema_in(&storage.pool, "public", policy)
                .await?;
        }
        let root = tempfile::tempdir()?;
        let checkout = root.path().join("checkout");
        std::fs::create_dir(&checkout)?;
        let config_path = root.path().join("fleet.json");
        let config = serde_json::json!({
            "active": true,
            "policy": {
                "globalCap": 400,
                "solLowAutoRatio": 99,
                "budgets": {
                    "builds": 65535,
                    "gpuSlots": 65535,
                    "memoryBytes": 18446744073709551615u64,
                    "diskBytes": 18446744073709551615u64
                }
            },
            "lanes": [{
                "key": "local-test",
                "projectId": "local-test",
                "projectName": "Local test",
                "projectPrefix": "test",
                "modelPrefix": "test",
                "repoId": "local-test",
                "ownerId": "local-test",
                "owner": "Local test",
                "workspaceRoot": root.path(),
                "checkout": checkout,
                "stateFile": root.path().join("state.json"),
                "gpuSlots": 1,
                "maxActive": 1,
                "maxParked": 1,
                "publication": {"target": "owner/repo", "base": "main"},
                "pressure": {"lowDiskBytes": 1, "lowMemoryBytes": 1, "sampleIntervalSecs": 1, "maxAgeSecs": 1},
                "routes": [{
                    "role": "test",
                    "provider": "ai-deals",
                    "model": "auto",
                    "resources": {"builds": 0, "gpuSlots": 0, "memoryBytes": 0, "diskBytes": 0}
                }]
            }]
        });
        std::fs::write(&config_path, serde_json::to_vec(&config)?)?;
        storage.fleet_config = Some(std::sync::Arc::new(
            scarlett_runtime::fleet_config::FleetConfig::load(&config_path)?,
        ));
        config_root = Some(root);
    }
    let (_, shutdown) = tokio::sync::watch::channel(false);
    let runtime = DispatchRuntime::new(storage.pool.clone(), shutdown);
    let app = router(
        storage.clone(),
        Default::default(),
        Default::default(),
        Original::Disabled,
        runtime,
    );
    Ok((app, db, config_root))
}

async fn send(
    app: &axum::Router,
    host: &str,
    origin: Option<&str>,
) -> TestResult<(StatusCode, Value)> {
    let mut builder = Request::builder()
        .extension(crate::connection_metadata::loopback())
        .uri(PATH)
        .header(header::HOST, host)
        .header("X-Scarlett-Project", PROJECT)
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
async fn mounted_fleet_status_reports_unconfigured_without_querying_fleet_tables() -> TestResult {
    let (app, db, _config_root) = mounted(false, false).await?;
    let (status, body) = send(&app, "localhost:4111", Some("http://localhost:4111")).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body, serde_json::json!({"configured": false}));
    db.stop().await?;
    Ok(())
}

#[tokio::test]
async fn mounted_fleet_status_keeps_configured_query_failures_as_server_errors() -> TestResult {
    let (app, db, _config_root) = mounted(true, false).await?;
    let (status, body) = send(&app, "localhost:4111", Some("http://localhost:4111")).await?;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{body}");
    assert_eq!(body["error"], "fleet_status_unavailable");
    db.stop().await?;
    Ok(())
}

#[tokio::test]
async fn mounted_fleet_status_returns_ledger_snapshot_and_requires_authenticated_host() -> TestResult
{
    let (app, db, _config_root) = mounted(true, true).await?;
    let (status, body) = send(&app, "localhost:4111", Some("http://localhost:4111")).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["configured"], true);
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
    assert_eq!(
        body["throughput"]["verifiedShipmentsPerMinute"],
        Value::Null
    );
    assert!(body["intake"]["paused"].is_boolean());
    let (status, body) = send(&app, "example.com", None).await?;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "{body}");
    let (status, body) = send(&app, "localhost:4111", Some("https://example.com")).await?;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "{body}");
    db.stop().await?;
    Ok(())
}

#[tokio::test]
async fn mounted_status_counts_unique_verified_integrations_over_elapsed_hour() -> TestResult {
    let (app, db, root) = mounted(true, true).await?;
    let root = root.ok_or("missing fleet configuration")?;
    let now = chrono::Utc::now();
    let first = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    let second = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
    let third = "cccccccccccccccccccccccccccccccccccccccc";
    let entry = |sha: &str, pull: &str, minutes: i64| serde_json::json!({
        "mergeSha": sha, "target": "owner/repo", "base": "main",
        "baseSha": "dddddddddddddddddddddddddddddddddddddddd",
        "headSha": "eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee",
        "pullRequest": pull, "laneKey": "local-test", "projectId": "local-test",
        "ownerId": "local-test",
        "verifiedAt": (now - chrono::Duration::minutes(minutes)).to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
    });
    let receipts = serde_json::json!({"verifiedMerges": {
        (first): entry(first, "42", 50),
        (second): entry(second, "42", 20),
        (third): entry(third, "43", 10)
    }});
    std::fs::write(root.path().join("state.merge.json"), serde_json::to_vec(&receipts)?)?;
    let (status, body) = send(&app, "localhost:4111", Some("http://localhost:4111")).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["throughput"]["verifiedIntegrationsPerHour"], 2);
    assert_eq!(body["throughput"]["verifiedShipments"], 0);
    db.stop().await?;
    Ok(())
}
