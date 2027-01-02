use scarlett_flow::{Event, engine::Target};
use scarlett_runtime::flow::{
    owner::{self, Owner, StandardPolicy},
    steps::{
        Worker,
        workspace::{Capabilities, Workspaces},
    },
    store::{projects, steps},
};
use serde_json::json;
use sqlx::PgPool;
use std::path::PathBuf;
use uuid::Uuid;

#[cfg(target_os = "linux")]
mod report_restart;
mod secret_run;

const PROJECT: &str = "isolated-build";
const MACHINE: &str = "build-a";
type Test = Result<(), Box<dyn std::error::Error>>;

async fn setup(
    pool: &PgPool,
    root: PathBuf,
    source: &str,
) -> Result<(Owner<StandardPolicy>, Workspaces, Uuid), sqlx::Error> {
    owner::install(pool).await?;
    let id = owner::start_yaml(pool, PROJECT, "build", source, json!({})).await?;
    let mut driver = Owner::new(
        pool.to_owned(),
        "build-owner".into(),
        "scheduler".into(),
        StandardPolicy::default(),
    );
    let shard = sqlx::query_scalar("SELECT shard FROM flow.run WHERE run_id=$1")
        .bind(id)
        .fetch_one(pool)
        .await?;
    assert!(driver.claim(shard).await?);
    let workspaces =
        Workspaces::new(pool.to_owned(), MACHINE.into(), "spaces".into(), root, None).await?;
    workspaces.heartbeat().await?;
    driver.tick().await?;
    let queued: i64 = sqlx::query_scalar("SELECT count(*) FROM flow.step WHERE run_id=$1")
        .bind(id)
        .fetch_one(pool)
        .await?;
    assert_eq!(queued, 0);
    assert!(workspaces.tick().await?);
    driver.tick().await?;
    let job: (String, String, String) =
        sqlx::query_as("SELECT machine,queue,state FROM flow.step WHERE run_id=$1 AND firing=1")
            .bind(id)
            .fetch_one(pool)
            .await?;
    assert_eq!(
        job,
        (
            MACHINE.to_owned(),
            "sandbox".to_owned(),
            "queued".to_owned()
        )
    );
    Ok((driver, workspaces, id))
}

async fn location(pool: &PgPool, run: Uuid) -> Result<PathBuf, sqlx::Error> {
    let path: String =
        sqlx::query_scalar("SELECT sandbox_ref FROM flow.scope WHERE run_id=$1 AND state='held'")
            .bind(run)
            .fetch_one(pool)
            .await?;
    Ok(PathBuf::from(path))
}

#[tokio::test]
#[ignore]
async fn prepared_workspace_keeps_uncommitted_files_and_unborn_branch() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let tmp = tempfile::tempdir()?;
    let source = tmp.path().join("source");
    std::fs::create_dir(&source)?;
    let git = std::process::Command::new("git")
        .args(["init", "--quiet", "--initial-branch=prepared"])
        .current_dir(&source)
        .status()?;
    assert!(git.success());
    std::fs::write(source.join("draft.txt"), "preserve me")?;
    owner::install(pool).await?;
    let id = owner::start_yaml(pool, PROJECT, "prepared", "nodes: {build: {run: 'true'}}", json!({})).await?;
    let shard = sqlx::query_scalar("SELECT shard FROM flow.run WHERE run_id=$1")
        .bind(id).fetch_one(pool).await?;
    let mut driver = Owner::new(pool.to_owned(), "prepared-owner".into(), "scheduler".into(), StandardPolicy::default());
    assert!(driver.claim(shard).await?);
    let spaces = Workspaces::new(pool.to_owned(), MACHINE.into(), "spaces".into(), tmp.path().join("workspaces"), Some(source)).await?;
    spaces.heartbeat().await?;
    driver.tick().await?;
    assert!(spaces.tick().await?);
    let workspace = location(pool, id).await?;
    assert_eq!(std::fs::read_to_string(workspace.join("draft.txt"))?, "preserve me");
    assert_eq!(std::fs::read_to_string(workspace.join(".git/HEAD"))?, "ref: refs/heads/prepared\n");
    assert!(!workspace.join("README.md").exists());
    assert!(!workspace.join(".git/index").exists());
    Ok(())
}

#[tokio::test]
#[ignore]
async fn process_rejects_a_missing_workspace_without_recreating_it() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let tmp = tempfile::tempdir()?;
    let (mut driver, _spaces, id) = setup(
        pool,
        tmp.path().join("workspaces"),
        "nodes: {build: {run: 'printf should-not-run'}}",
    )
    .await?;
     let workspace = location(pool, id).await?;
     std::fs::remove_dir_all(&workspace)?;
     drop(driver);
     let shard: i16 = sqlx::query_scalar("SELECT shard FROM flow.run WHERE project_id=$1 AND run_id=$2")
         .bind(PROJECT)
         .bind(id)
         .fetch_one(pool)
         .await?;
     super::expire(pool, shard).await?;
     let mut driver = Owner::new(
         pool.to_owned(),
         "recovery-owner".into(),
         "scheduler".into(),
         StandardPolicy::default(),
     );
     assert!(driver.claim(shard).await?);
     driver.tick().await?;
     assert!(!workspace.exists());
     let worker = Worker {
        pool: pool.to_owned(),
        machine: MACHINE.into(),
        owner: "missing-workspace-worker".into(),
        model: None,
        judge: None,
        publish: None,
        remote: None,
    };
    assert!(worker.tick("sandbox").await?);
    for _ in 0..4 {
        driver.tick().await?;
    }
    assert_eq!(projects::status(pool, PROJECT, id).await?.as_deref(), Some("failed"));
    assert!(!workspace.exists());
    Ok(())
}

#[tokio::test]
#[ignore]
async fn pinned_process_cancels_without_running_and_releases_only_its_workspace() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let tmp = tempfile::tempdir()?;
    let sibling = tmp.path().join("not-a-workspace");
    std::fs::write(&sibling, "keep")?;
    let (mut driver, spaces, id) = setup(
        pool,
        tmp.path().join("workspaces"),
        "nodes: {build: {run: 'exit 42'}}",
    )
    .await?;
    let workspace = location(pool, id).await?;
    assert!(workspace.is_dir() && workspace.starts_with(tmp.path()));
    assert!(
        steps::claim(pool, "sandbox", "build-b", "other", 30_000)
            .await?
            .is_none()
    );
    assert!(
        owner::control(
            pool,
            PROJECT,
            id,
            "cancel-before-claim",
            &Event::Cancel(Target::Root)
        )
        .await?
    );
    for _ in 0..4 {
        driver.tick().await?;
    }
    assert_eq!(
        projects::status(pool, PROJECT, id).await?.as_deref(),
        Some("cancelled")
    );
    assert!(spaces.tick().await?);
    assert!(!spaces.tick().await?);
    assert!(!workspace.exists());
    assert_eq!(std::fs::read_to_string(sibling)?, "keep");
    let rows: Vec<(String, i64)> =
        sqlx::query_as("SELECT state,claim_no FROM flow.step WHERE run_id=$1")
            .bind(id)
            .fetch_all(pool)
            .await?;
    assert_eq!(rows, [("dropped".to_owned(), 0)]);
    Ok(())
}

#[tokio::test]
#[ignore]
async fn judge_work_requires_a_capable_machine_and_a_capable_worker() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    let source = "nodes: {review: {step: judge, config: {commit: '0123456789abcdef0123456789abcdef01234567'}}}";
    let id = owner::start_yaml(pool, PROJECT, "review", source, json!({})).await?;
    let shard = sqlx::query_scalar("SELECT shard FROM flow.run WHERE run_id=$1")
        .bind(id)
        .fetch_one(pool)
        .await?;
    let mut driver = Owner::new(
        pool.to_owned(),
        "scheduler".into(),
        "boss".into(),
        StandardPolicy::default(),
    );
    assert!(driver.claim(shard).await?);
    driver.tick().await?;
    let root = tempfile::tempdir()?;
    let spaces = Workspaces::new(
        pool.to_owned(),
        MACHINE.into(),
        "spaces".into(),
        root.path().to_owned(),
        None,
    )
    .await?;
    assert!(!spaces.tick().await?);
    let spaces = spaces.with_capabilities(Capabilities {
        model: false,
        judge: true,
    });
    assert!(spaces.tick().await?);
    driver.tick().await?;
    let worker = Worker {
        pool: pool.to_owned(),
        machine: MACHINE.into(),
        owner: "plain".into(),
        model: None,
        judge: None,
        publish: None,
        remote: None,
    };
    assert!(!worker.tick("sandbox").await?);
    assert!(!worker.tick("judge").await?);
    let row: (String, String, i64) =
        sqlx::query_as("SELECT queue,state,claim_no FROM flow.step WHERE run_id=$1")
            .bind(id)
            .fetch_one(pool)
            .await?;
    assert_eq!(row, ("judge".into(), "queued".into(), 0));
    assert!(
        steps::claim(pool, "judge", "elsewhere", "other", 30000)
            .await?
            .is_none()
    );
    assert!(owner::control(pool, PROJECT, id, "stop", &Event::Kill(Target::Root)).await?);
    for _ in 0..3 {
        driver.tick().await?;
    }
    let spaces = spaces.with_capabilities(Capabilities::default());
    assert!(spaces.tick().await?);
    assert_eq!(
        projects::status(pool, PROJECT, id).await?.as_deref(),
        Some("cancelled")
    );
    Ok(())
}

#[cfg(target_os = "linux")]
#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL and SCARLETT_FLOW_SANDBOX_TEST=yes"]
async fn command_output_extends_step_and_run_inactivity() -> Test {
    if std::env::var("SCARLETT_FLOW_SANDBOX_TEST").as_deref() != Ok("yes") {
        return Err("SCARLETT_FLOW_SANDBOX_TEST=yes is required".into());
    }
    let db = super::fixture().await?;
    let pool = &db.pool;
    let tmp = tempfile::tempdir()?;
    let source = "stall_timeout: 2s\nnodes:\n  build:\n    run: |\n      for i in 1 2 3 4 5 6; do echo active; sleep 0.5; done\n    stall_timeout: 2s\n";
    let (mut driver, _spaces, id) = setup(pool, tmp.path().to_owned(), source).await?;
    let worker = Worker {
        pool: pool.to_owned(), machine: MACHINE.into(), owner: "active-worker".into(),
        model: None, judge: None, publish: None, remote: None,
    };
    assert!(worker.tick("sandbox").await?);
    for _ in 0..8 { driver.tick().await?; }
    assert_eq!(projects::status(pool, PROJECT, id).await?.as_deref(), Some("success"));
    let report = owner::inspect(pool, PROJECT, id).await?;
    assert_eq!(report["outcomes"][0]["output"]["stdout"], "active\nactive\nactive\nactive\nactive\nactive\n");
    Ok(())
}

#[cfg(target_os = "linux")]
#[tokio::test]
#[ignore]
async fn isolated_process_writes_only_inside_its_shared_workspace() -> Test {
    if std::env::var("SCARLETT_FLOW_SANDBOX_TEST").as_deref() != Ok("yes") {
        return Ok(());
    }
    let db = super::fixture().await?;
    let pool = &db.pool;
    let tmp = tempfile::tempdir()?;
    let source = r#"finish: verify
nodes:
  build:
    run: |
      test -z "$DATABASE_URL$SCARLETT_PG_TEST_URL$SCARLETT_PG_WORKFLOW_TEST_URL" || exit 17
      test ! -e /work/Cargo.toml || exit 18
      printf '%s\n' 'verified content' > artifact
    next: verify
  verify:
    run: |
      test "$(cat artifact)" = 'verified content' && printf '%s' 'ok'
"#;
    let (mut driver, spaces, id) = setup(pool, tmp.path().to_owned(), source).await?;
    let worker = Worker {
        pool: pool.to_owned(),
        machine: MACHINE.into(),
        owner: "worker-a".into(),
        model: None,
        judge: None,
        publish: None,
        remote: None,
    };
    let workspace = location(pool, id).await?;
    assert!(worker.tick("sandbox").await?);
    driver.tick().await?;
    let report = owner::inspect(pool, PROJECT, id).await?;
    assert_eq!(report["outcomes"][0]["status"], "success", "{report}");
    assert_eq!(
        std::fs::read_to_string(workspace.join("artifact"))?,
        "verified content\n"
    );
    assert!(worker.tick("sandbox").await?);
    driver.tick().await?;
    assert_eq!(
        projects::status(pool, PROJECT, id).await?.as_deref(),
        Some("success")
    );
     let report = owner::inspect(pool, PROJECT, id).await?;
     assert_eq!(report["outcomes"][1]["output"]["stdout"], "ok");
     let result: Option<Vec<u8>> = sqlx::query_scalar(
         "SELECT result FROM flow.run WHERE project_id=$1 AND run_id=$2",
     )
     .bind(PROJECT)
     .bind(id)
     .fetch_one(pool)
     .await?;
     let result = result.ok_or("run has no result")?;
     let result: serde_json::Value = serde_json::from_str(&super::unpack(&result))?;
     assert_eq!(result["stdout"], "ok");
     assert!(spaces.tick().await?);
    assert!(!workspace.exists());
    Ok(())
}
