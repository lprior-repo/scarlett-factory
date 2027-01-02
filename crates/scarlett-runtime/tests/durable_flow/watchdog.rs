use scarlett_runtime::flow::owner::{self, HoldReason, Owner, StandardPolicy};
use scarlett_runtime::flow::store::{codec, steps};
use serde_json::json;
use sqlx::PgPool;
use uuid::Uuid;

use scarlett_runtime::flow::steps::workspace::Workspaces;

type Test = Result<(), Box<dyn std::error::Error>>;

async fn launch(pool: &PgPool, root: &std::path::Path, run_limit: u64, step_limit: u64) -> Result<(Uuid, Owner<StandardPolicy>, Workspaces), sqlx::Error> {
    owner::install(pool).await?;
    let source = format!("stall_timeout: {run_limit}\nnodes:\n  check:\n    step: process\n    config: {{command: echo}}\n    stall_timeout: {step_limit}\n");
    let run = owner::start_yaml(pool, "watchdog", &Uuid::new_v4().to_string(), &source, json!({})).await?;
    let spaces = Workspaces::new(pool.clone(), "machine".into(), "spaces".into(), root.to_owned(), None).await?;
    spaces.heartbeat().await?;
    let mut driver = acquire(pool, run).await?;
    assert!(spaces.tick().await?);
    driver.tick().await?;
    Ok((run, driver, spaces))
}

async fn acquire(pool: &PgPool, run: Uuid) -> Result<Owner<StandardPolicy>, sqlx::Error> {
    let shard: i16 = sqlx::query_scalar("SELECT shard FROM flow.run WHERE run_id=$1")
        .bind(run).fetch_one(pool).await?;
    let mut driver = Owner::new(pool.clone(), Uuid::new_v4().to_string(), "machine".into(), StandardPolicy::default());
    assert!(driver.claim(shard).await?);
    for _ in 0..8 { driver.tick().await?; }
    Ok(driver)
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn expired_run_survives_owner_handoff_and_refuses_a_late_claim() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let root = tempfile::tempdir()?;
    let (run, driver, spaces) = launch(pool, root.path(), 60000, 0).await?;
    drop(driver);
    sqlx::query("UPDATE flow.shard SET lease_until=clock_timestamp()-interval '1 second' WHERE shard=(SELECT shard FROM flow.run WHERE run_id=$1)")
        .bind(run).execute(pool).await?;
    let limit: i64 = sqlx::query_scalar("UPDATE flow.timer SET due_at=clock_timestamp()-interval '1 second' WHERE run_id=$1 AND kind='run_stall' RETURNING stall_ms")
        .bind(run).fetch_one(pool).await?;
    assert_eq!(limit, 60000);
    assert!(steps::claim(pool, "sandbox", "machine", "late", 30000).await?.is_none());
    let mut driver = acquire(pool, run).await?;
    spaces.tick().await?;
    driver.tick().await?;
    let (status, result): (String, Vec<u8>) = sqlx::query_as("SELECT status,result FROM flow.run WHERE run_id=$1")
        .bind(run).fetch_one(pool).await?;
    assert_eq!(status, "cancelled");
    assert_eq!(codec::unpack(&result)?, r#"{"reason":"run_inactivity_timeout"}"#);
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn cancellation_clears_due_watchdogs_on_an_already_signalled_worker() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let root = tempfile::tempdir()?;
    let (run, driver, _spaces) = launch(pool, root.path(), 60000, 60000).await?;
    let claim = steps::claim(pool, "sandbox", "machine", "worker", 30000)
        .await?.ok_or(sqlx::Error::RowNotFound)?;
    assert_eq!(claim.key.run_id, run);
    sqlx::query("UPDATE flow.step SET signal='cancel' WHERE run_id=$1 AND execution=$2 AND firing=$3 AND attempt=$4")
        .bind(run).bind(claim.key.execution).bind(claim.key.firing).bind(claim.key.attempt)
        .execute(pool).await?;
    sqlx::query("UPDATE flow.timer SET due_at=clock_timestamp()-interval '1 second' WHERE run_id=$1 AND kind IN ('stall','run_stall')")
        .bind(run).execute(pool).await?;
    assert!(owner::cancel_execution(pool, "watchdog", run, claim.key.execution).await?);
    drop(driver);
    sqlx::query("UPDATE flow.shard SET lease_until=clock_timestamp()-interval '1 second' WHERE shard=(SELECT shard FROM flow.run WHERE run_id=$1)")
        .bind(run).execute(pool).await?;
    let mut driver = acquire(pool, run).await?;
    let remaining: i64 = sqlx::query_scalar("SELECT count(*) FROM flow.timer WHERE run_id=$1 AND kind IN ('stall','run_stall')")
        .bind(run).fetch_one(pool).await?;
    assert_eq!(remaining, 0);
    assert!(steps::acknowledge_cancel(pool, &claim).await?);
    for _ in 0..8 { driver.tick().await?; }
    let status: String = sqlx::query_scalar("SELECT status FROM flow.run WHERE run_id=$1")
        .bind(run).fetch_one(pool).await?;
    assert_eq!(status, "cancelled");
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn disabled_watchdogs_leave_a_recovered_command_claimable() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let root = tempfile::tempdir()?;
    let (run, driver, _spaces) = launch(pool, root.path(), 0, 0).await?;
    drop(driver);
    sqlx::query("UPDATE flow.shard SET lease_until=clock_timestamp()-interval '1 second' WHERE shard=(SELECT shard FROM flow.run WHERE run_id=$1)")
        .bind(run).execute(pool).await?;
    let _driver = acquire(pool, run).await?;
    let armed: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM flow.timer WHERE run_id=$1 AND stall_ms IS NOT NULL)")
        .bind(run).fetch_one(pool).await?;
    assert!(!armed);
    let claim = steps::claim(pool, "sandbox", "machine", "worker", 30000).await?
        .ok_or(sqlx::Error::RowNotFound)?;
    assert_eq!(claim.key.run_id, run);
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn pause_parks_step_clock_and_release_restores_the_full_step_limit() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let root = tempfile::tempdir()?;
    let (run, _driver, _spaces) = launch(pool, root.path(), 0, 60000).await?;
    sqlx::query("UPDATE flow.timer SET due_at=clock_timestamp()+interval '5 seconds' WHERE run_id=$1")
        .bind(run).execute(pool).await?;
    let mut tx = pool.begin().await?;
    owner::hold(&mut tx, "watchdog", run, HoldReason::Paused).await?;
    tx.commit().await?;
    let clocks: Vec<(String, bool)> = sqlx::query_as("SELECT kind,isfinite(due_at) FROM flow.timer WHERE run_id=$1 AND stall_ms IS NOT NULL")
        .bind(run).fetch_all(pool).await?;
    assert_eq!(clocks, vec![("stall".to_owned(), false)]);
    let mut tx = pool.begin().await?;
    owner::release(&mut tx, "watchdog", run, HoldReason::Paused).await?;
    tx.commit().await?;
    let restored: bool = sqlx::query_scalar("SELECT due_at BETWEEN clock_timestamp()+interval '55 seconds' AND clock_timestamp()+interval '60 seconds' FROM flow.timer WHERE run_id=$1 AND kind='stall'")
        .bind(run).fetch_one(pool).await?;
    assert!(restored);
    assert!(steps::claim(pool, "sandbox", "machine", "worker", 30000).await?.is_some());
    Ok(())
}
