use scarlett_flow::engine::{Outcome, Status};
use scarlett_runtime::flow::{
    owner::{self, Owner, StandardPolicy},
    steps::{Job, results, workspace::Workspaces},
    store::{steps, workspaces},
};
use serde_json::json;
use sqlx::PgPool;
use std::{fs::File, path::PathBuf, process::Command};

const MACHINE: &str = "release-machine";

type Test = Result<(), Box<dyn std::error::Error>>;

async fn process(pool: &PgPool) -> Result<PathBuf, Box<dyn std::error::Error>> {
    let claim = steps::claim(pool, "sandbox", MACHINE, "process-worker", 30_000)
        .await?
        .ok_or("step was not queued")?;
    let job: Job = serde_json::from_str(&claim.body)?;
    let location = PathBuf::from(job.workspace.ok_or("no workspace")?);
    assert!(location.is_dir());
    let result = results::finish(
        claim.key,
        Outcome::new(Status::Success, json!({"completed": "release"})),
    )?;
    assert!(steps::complete(pool, &claim, &result).await?);
    Ok(location)
}

async fn setup()
-> Result<(super::Db, Workspaces, tempfile::TempDir, PathBuf), Box<dyn std::error::Error>> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let root = tempfile::tempdir()?;
    owner::install(pool).await?;
    let run = owner::start_yaml(
        pool,
        "release",
        "fresh",
        "nodes: {build: {run: build}}",
        json!({}),
    )
    .await?;
    let shard = sqlx::query_scalar("SELECT shard FROM flow.run WHERE run_id=$1")
        .bind(run)
        .fetch_one(pool)
        .await?;
    let mut driver = Owner::new(
        pool.to_owned(),
        "release-owner".into(),
        MACHINE.into(),
        StandardPolicy::default(),
    );
    assert!(driver.claim(shard).await?);
    let worker = Workspaces::new(
        pool.to_owned(),
        MACHINE.into(),
        "workspace-owner".into(),
        root.path().to_owned(),
        None,
    )
    .await?;
    worker.heartbeat().await?;
    driver.tick().await?;
    assert!(worker.tick().await?);
    driver.tick().await?;
    let location = process(pool).await?;
    driver.tick().await?;
    Ok((db, worker, root, location))
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL and workspace confinement"]
async fn an_empty_workspace_starts_at_a_real_root_commit() -> Test {
    let (_db, _worker, _root, location) = setup().await?;
    let commit = Command::new("git")
        .current_dir(&location)
        .args(["rev-list", "--parents", "HEAD"])
        .output()?;
    assert!(commit.status.success());
    let history = std::str::from_utf8(&commit.stdout)?;
    assert_eq!(history.lines().count(), 1);
    assert_eq!(history.split_whitespace().count(), 1);
    let files = Command::new("git")
        .current_dir(&location)
        .args(["ls-tree", "-r", "--name-only", "HEAD"])
        .output()?;
    assert!(files.status.success());
    assert!(files.stdout.is_empty());
    Ok(())
}

async fn release_after_lock(lock_shared: bool) -> Test {
    let (_db, worker, _root, location) = setup().await?;
    let lock = File::open(&location)?;
    if lock_shared {
        lock.lock_shared()?;
    } else {
        lock.lock()?;
    }
    assert!(!worker.tick().await?);
    assert!(location.is_dir());
    lock.unlock()?;
    assert!(worker.tick().await?);
    assert!(!location.exists());
    assert!(!worker.tick().await?);
    assert!(!location.exists());
    Ok(())
}

#[tokio::test]
#[ignore]
async fn owner_release_accepts_missing_workspace_after_prior_crash() -> Test {
    let (db, worker, _root, location) = setup().await?;
    let claim = workspaces::claim(&db.pool, "sandbox", MACHINE, "release-worker", 30_000)
        .await?
        .ok_or("missing release claim")?;
    assert_eq!(claim.state, "releasing");
    std::fs::remove_dir_all(&location)?;
    sqlx::query(
        "UPDATE flow.scope SET claim_until=clock_timestamp()-interval '1 second' WHERE run_id=$1",
    )
    .bind(claim.run_id)
    .execute(&db.pool)
    .await?;
    assert!(worker.tick().await?);
    assert!(!workspaces::complete(&db.pool, &claim, None).await?);
    assert!(!location.exists());
    Ok(())
}

#[tokio::test]
#[ignore]
async fn owner_release_preserves_workspace_while_exclusive_file_lock_is_held() -> Test {
    release_after_lock(false).await
}

#[tokio::test]
#[ignore]
async fn owner_release_preserves_workspace_while_shared_file_lock_is_held() -> Test {
    release_after_lock(true).await
}
