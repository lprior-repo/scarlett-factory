use scarlett_flow::engine::{Outcome, Status};
use scarlett_runtime::flow::{
    owner::{self, Owner, StandardPolicy},
    steps::{Job, results, workspace::Workspaces},
    store::{projects, steps, workspaces},
};
use serde_json::json;
use sqlx::PgPool;
use std::path::PathBuf;

const MACHINE: &str = "reentry-machine";

async fn remote_process(pool: &PgPool, name: &str) -> Result<PathBuf, Box<dyn std::error::Error>> {
    let claim = steps::claim(pool, "sandbox", MACHINE, "process-worker", 30_000)
        .await?
        .ok_or("step was not queued")?;
    let job: Job = serde_json::from_str(&claim.body)?;
    assert_eq!(job.node, name);
    let location = PathBuf::from(job.workspace.ok_or("no workspace")?);
    assert!(location.is_dir());
    let result = results::finish(
        claim.key,
        Outcome::new(Status::Success, json!({"completed":name})),
    )?;
    assert!(steps::complete(pool, &claim, &result).await?);
    Ok(location)
}

#[tokio::test]
#[ignore]
async fn owner_reentry_uses_distinct_fresh_workspaces_and_fences_late_release()
-> Result<(), Box<dyn std::error::Error>> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let root = tempfile::tempdir()?;
    let source = "scopes: [A, B]\nnodes:\n  first: {run: first, scope: A, next: second}\n  second: {run: second, scope: B, next: again}\n  again: {run: again, scope: A, fresh_workspace: true}\n";
    owner::install(pool).await?;
    let run = owner::start_yaml(pool, "reentry", "fresh", source, json!({})).await?;
    let shard = sqlx::query_scalar("SELECT shard FROM flow.run WHERE run_id=$1")
        .bind(run)
        .fetch_one(pool)
        .await?;
    let mut driver = Owner::new(
        pool.to_owned(),
        "reentry-owner".into(),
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
    let first = remote_process(pool, "first").await?;
    std::fs::write(first.join("old-file"), "old")?;
    driver.tick().await?;
    let release = workspaces::claim(pool, "sandbox", MACHINE, "old-release", 30_000)
        .await?
        .ok_or("missing old release")?;
    assert_eq!(
        (release.state.as_str(), release.scope, release.instance),
        ("releasing", 1, 1)
    );
    assert!(worker.tick().await?);
    driver.tick().await?;
    let second = remote_process(pool, "second").await?;
    driver.tick().await?;
    assert!(worker.tick().await?);
    driver.tick().await?;
    let again = remote_process(pool, "again").await?;
    assert_ne!(first, again);
    assert!(!again.join("old-file").exists());
    assert!(first.is_dir() && second.is_dir());
    std::fs::write(again.join("new-file"), "new")?;
    sqlx::query("UPDATE flow.scope SET claim_until=clock_timestamp()-interval '1 second' WHERE run_id=$1 AND scope=1 AND instance=1")
        .bind(run).execute(pool).await?;
    assert!(worker.tick().await?);
    assert!(!workspaces::complete(pool, &release, None).await?);
    assert!(!first.exists());
    assert_eq!(std::fs::read_to_string(again.join("new-file"))?, "new");
    driver.tick().await?;
    assert!(worker.tick().await?);
    assert!(worker.tick().await?);
    assert!(!worker.tick().await?);
    assert!(!again.exists() && !second.exists());
    assert_eq!(
        projects::status(pool, "reentry", run).await?.as_deref(),
        Some("success")
    );
    let visits:Vec<(i32,i32)>=sqlx::query_as("SELECT scope,instance FROM flow.scope WHERE run_id=$1 AND state='released' ORDER BY scope,instance").bind(run).fetch_all(pool).await?;
    assert_eq!(visits, [(1, 1), (1, 2), (2, 1)]);
    Ok(())
}
