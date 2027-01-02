use scarlett_runtime::flow::owner::{self, HoldReason, Owner, StandardPolicy};
use scarlett_runtime::flow::store::{codec, steps};
use serde_json::json;
use sqlx::PgPool;
use uuid::Uuid;

use scarlett_runtime::flow::steps::workspace::Workspaces;

type Test = Result<(), Box<dyn std::error::Error>>;

async fn launch(pool: &PgPool, root: &std::path::Path, run_limit: u64, step_limit: u64) -> Result<(Uuid, Owner<StandardPolicy>, Workspaces), sqlx::Error> {
    let source = format!("stall_timeout: {run_limit}\nnodes:\n  check:\n    step: process\n    config: {{command: echo}}\n    stall_timeout: {step_limit}\n");
    launch_yaml(pool, root, &source).await
}

async fn launch_yaml(pool: &PgPool, root: &std::path::Path, source: &str) -> Result<(Uuid, Owner<StandardPolicy>, Workspaces), sqlx::Error> {
    owner::install(pool).await?;
    let run = owner::start_yaml(pool, "watchdog", &Uuid::new_v4().to_string(), source, json!({})).await?;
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
    let (status, result): (String, Vec<u8>) = sqlx::query_as("SELECT status,result FROM flow.run WHERE run_id=$1")
        .bind(run).fetch_one(pool).await?;
    assert_eq!(status, "cancelled");
    assert_eq!(codec::unpack(&result)?, r#"{"reason":"cancelled"}"#);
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
async fn quiet_parallel_children_stall_and_settle_the_run() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let root = tempfile::tempdir()?;
    let source = "stall_timeout: 60000\nnodes:\n  start: {step: noop, parallel: [first, second]}\n  first: {step: process, config: {command: echo}}\n  second: {step: process, config: {command: echo}}\n";
    let (run, driver, _spaces) = launch_yaml(pool, root.path(), source).await?;
    drop(driver);
    sqlx::query("UPDATE flow.shard SET lease_until=clock_timestamp()-interval '1 second' WHERE shard=(SELECT shard FROM flow.run WHERE run_id=$1)")
        .bind(run).execute(pool).await?;
    sqlx::query("UPDATE flow.timer SET due_at=clock_timestamp()-interval '1 second' WHERE run_id=$1 AND kind='run_stall'")
        .bind(run).execute(pool).await?;
    let _driver = acquire(pool, run).await?;
    let (status, result): (String, Vec<u8>) = sqlx::query_as("SELECT status,result FROM flow.run WHERE run_id=$1")
        .bind(run).fetch_one(pool).await?;
    assert_eq!(status, "cancelled");
    assert_eq!(codec::unpack(&result)?, r#"{"reason":"run_inactivity_timeout"}"#);
    let open: i64 = sqlx::query_scalar("SELECT count(*) FROM flow.step WHERE run_id=$1 AND state IN ('queued','running')")
        .bind(run).fetch_one(pool).await?;
    assert_eq!(open, 0);
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn claimed_quiet_request_is_cancelled_at_the_run_deadline() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let root = tempfile::tempdir()?;
    let (run, driver, _spaces) = launch(pool, root.path(), 60000, 0).await?;
    let claim = steps::claim(pool, "sandbox", "machine", "worker", 30000)
        .await?.ok_or(sqlx::Error::RowNotFound)?;
    assert_eq!(claim.key.run_id, run);
    drop(driver);
    sqlx::query("UPDATE flow.shard SET lease_until=clock_timestamp()-interval '1 second' WHERE shard=(SELECT shard FROM flow.run WHERE run_id=$1)")
        .bind(run).execute(pool).await?;
    sqlx::query("UPDATE flow.timer SET due_at=clock_timestamp()-interval '1 second' WHERE run_id=$1 AND kind='run_stall'")
        .bind(run).execute(pool).await?;
    let mut driver = acquire(pool, run).await?;
    assert!(steps::acknowledge_cancel(pool, &claim).await?);
    for _ in 0..8 { driver.tick().await?; }
    let (status, result): (String, Vec<u8>) = sqlx::query_as("SELECT status,result FROM flow.run WHERE run_id=$1")
        .bind(run).fetch_one(pool).await?;
    assert_eq!(status, "cancelled");
    assert_eq!(codec::unpack(&result)?, r#"{"reason":"run_inactivity_timeout"}"#);
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn active_parallel_child_refreshes_shared_run_deadline() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let root = tempfile::tempdir()?;
    let source = "stall_timeout: 60000\nnodes:\n  start: {step: noop, parallel: [first, second]}\n  first: {step: process, config: {command: echo}}\n  second: {step: process, config: {command: echo}}\n";
    let (run, mut driver, _spaces) = launch_yaml(pool, root.path(), source).await?;
    let claim = steps::claim(pool, "sandbox", "machine", "worker", 30000).await?.ok_or(sqlx::Error::RowNotFound)?;
    sqlx::query("UPDATE flow.timer SET due_at=clock_timestamp()+interval '5 seconds' WHERE run_id=$1 AND kind='run_stall'")
        .bind(run).execute(pool).await?;
    let worker = scarlett_runtime::flow::steps::Worker { pool: pool.clone(), machine: "machine".into(), owner: "worker".into(), model: None, judge: None, publish: None, remote: None };
    assert!(worker.report_activity(&claim).await?);
    let remaining: bool = sqlx::query_scalar("SELECT due_at > clock_timestamp()+interval '50 seconds' FROM flow.timer WHERE run_id=$1 AND kind='run_stall'")
        .bind(run).fetch_one(pool).await?;
    assert!(remaining);
    driver.tick().await?;
    let status: String = sqlx::query_scalar("SELECT status FROM flow.run WHERE run_id=$1").bind(run).fetch_one(pool).await?;
    assert_eq!(status, "running");
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn pending_question_parks_run_clock_and_answer_restores_full_budget() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let root = tempfile::tempdir()?;
    let source = "stall_timeout: 60000\nnodes:\n  start: {step: noop, parallel: [question, work]}\n  question: {step: ask, config: {question: 'Continue?'}}\n  work: {step: process, config: {command: echo}}\n";
    let (run, mut driver, _spaces) = launch_yaml(pool, root.path(), source).await?;
    let (execution, firing, attempt): (i32, i64, i32) = sqlx::query_as(
        "SELECT execution,firing,attempt FROM flow.step WHERE run_id=$1 AND queue='wait' AND state='queued'",
    ).bind(run).fetch_one(pool).await?;
    let parked: bool = sqlx::query_scalar(
        "SELECT bool_and(NOT isfinite(due_at)) FROM flow.timer WHERE run_id=$1 AND kind='run_stall'",
    ).bind(run).fetch_one(pool).await?;
    assert!(parked);
    for _ in 0..8 { driver.tick().await?; }
    let status: String = sqlx::query_scalar("SELECT status FROM flow.run WHERE run_id=$1")
        .bind(run).fetch_one(pool).await?;
    assert_eq!(status, "running");
    let key = scarlett_runtime::flow::store::types::StepKey { run_id: run, execution, firing, attempt };
    assert!(owner::answer_execution(pool, "watchdog", key, json!("yes"),
        &scarlett_runtime::api_runs::control::Actor::System("test".into())).await?);
    let restored: bool = sqlx::query_scalar(
        "SELECT bool_and(due_at BETWEEN clock_timestamp()+interval '55 seconds' AND clock_timestamp()+interval '60 seconds') FROM flow.timer WHERE run_id=$1 AND kind='run_stall'",
    ).bind(run).fetch_one(pool).await?;
    assert!(restored);
    assert!(steps::claim(pool, "sandbox", "machine", "worker", 30000).await?.is_some());
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn pause_parks_run_clock_and_release_restores_full_inactivity_budget() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let root = tempfile::tempdir()?;
    let (run, mut driver, _spaces) = launch(pool, root.path(), 60000, 0).await?;
    sqlx::query("UPDATE flow.timer SET due_at=clock_timestamp()+interval '5 seconds' WHERE run_id=$1 AND kind='run_stall'")
        .bind(run).execute(pool).await?;
    let mut tx = pool.begin().await?;
    owner::hold(&mut tx, "watchdog", run, HoldReason::Paused).await?;
    tx.commit().await?;
    let parked: bool = sqlx::query_scalar("SELECT NOT isfinite(due_at) FROM flow.timer WHERE run_id=$1 AND kind='run_stall'")
        .bind(run).fetch_one(pool).await?;
    assert!(parked);
    assert!(steps::claim(pool, "sandbox", "machine", "worker", 30000).await?.is_none());
    driver.tick().await?;
    let mut tx = pool.begin().await?;
    owner::release(&mut tx, "watchdog", run, HoldReason::Paused, &scarlett_runtime::api_runs::control::Actor::System("test".into())).await?;
    tx.commit().await?;
    let restored: bool = sqlx::query_scalar("SELECT due_at BETWEEN clock_timestamp()+interval '55 seconds' AND clock_timestamp()+interval '60 seconds' FROM flow.timer WHERE run_id=$1 AND kind='run_stall'")
        .bind(run).fetch_one(pool).await?;
    assert!(restored);
    let claim = steps::claim(pool, "sandbox", "machine", "worker", 30000).await?.ok_or(sqlx::Error::RowNotFound)?;
    assert_eq!(claim.key.run_id, run);
    sqlx::query("UPDATE flow.timer SET due_at=clock_timestamp()-interval '1 second' WHERE run_id=$1 AND kind='run_stall'")
        .bind(run).execute(pool).await?;
    driver.tick().await?;
    assert!(steps::acknowledge_cancel(pool, &claim).await?);
    for _ in 0..8 { driver.tick().await?; }
    let (status, result): (String, Vec<u8>) = sqlx::query_as("SELECT status,result FROM flow.run WHERE run_id=$1")
        .bind(run).fetch_one(pool).await?;
    assert_eq!(status, "cancelled");
    assert_eq!(codec::unpack(&result)?, r#"{"reason":"run_inactivity_timeout"}"#);
    Ok(())
}

 #[tokio::test]
 #[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
 async fn dropped_paused_owner_recovers_with_inactivity_clocks_parked() -> Test {
     let db = super::fixture().await?;
     let pool = &db.pool;
     let root = tempfile::tempdir()?;
     let (run, driver, _spaces) = launch(pool, root.path(), 60000, 60000).await?;
     let mut tx = pool.begin().await?;
     owner::hold(&mut tx, "watchdog", run, HoldReason::Paused).await?;
     tx.commit().await?;
     drop(driver);
     sqlx::query("UPDATE flow.shard SET lease_until=clock_timestamp()-interval '1 second' WHERE shard=(SELECT shard FROM flow.run WHERE run_id=$1)")
         .bind(run).execute(pool).await?;
     let mut recovered = acquire(pool, run).await?;
     for _ in 0..8 { recovered.tick().await?; }
     let clocks: Vec<(String, bool)> = sqlx::query_as("SELECT kind,isfinite(due_at) FROM flow.timer WHERE run_id=$1 AND stall_ms IS NOT NULL ORDER BY kind")
         .bind(run).fetch_all(pool).await?;
     assert_eq!(clocks, vec![("run_stall".to_owned(), false), ("stall".to_owned(), false)]);
     assert!(steps::claim(pool, "sandbox", "machine", "worker", 30000).await?.is_none());
     let status: String = sqlx::query_scalar("SELECT status FROM flow.run WHERE run_id=$1")
         .bind(run).fetch_one(pool).await?;
     assert_eq!(status, "running");
     let mut tx = pool.begin().await?;
     owner::release(&mut tx, "watchdog", run, HoldReason::Paused, &scarlett_runtime::api_runs::control::Actor::System("test".into())).await?;
     tx.commit().await?;
     let restored: bool = sqlx::query_scalar("SELECT bool_and(due_at BETWEEN clock_timestamp()+interval '55 seconds' AND clock_timestamp()+interval '60 seconds') FROM flow.timer WHERE run_id=$1 AND stall_ms IS NOT NULL")
         .bind(run).fetch_one(pool).await?;
     assert!(restored);
     let claim = steps::claim(pool, "sandbox", "machine", "worker", 30000).await?.ok_or(sqlx::Error::RowNotFound)?;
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
    owner::release(&mut tx, "watchdog", run, HoldReason::Paused, &scarlett_runtime::api_runs::control::Actor::System("test".into())).await?;
    tx.commit().await?;
    let restored: bool = sqlx::query_scalar("SELECT due_at BETWEEN clock_timestamp()+interval '55 seconds' AND clock_timestamp()+interval '60 seconds' FROM flow.timer WHERE run_id=$1 AND kind='stall'")
        .bind(run).fetch_one(pool).await?;
    assert!(restored);
    assert!(steps::claim(pool, "sandbox", "machine", "worker", 30000).await?.is_some());
    Ok(())
}
