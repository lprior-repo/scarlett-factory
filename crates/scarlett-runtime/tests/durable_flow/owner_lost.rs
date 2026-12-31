use std::{fs, path::PathBuf};

use scarlett_flow::engine::Status;
use scarlett_runtime::flow::{
    owner::{self, Owner, StandardPolicy},
    steps::workspace::Workspaces,
    store::{machines, steps},
};
use serde_json::json;

const PROJECT: &str = "lost-workspace";
const MACHINE: &str = "sandbox-a";

#[tokio::test]
#[ignore]
async fn lost_machine_fails_pinned_job_once_and_reclaims_only_its_workspace()
-> Result<(), Box<dyn std::error::Error>> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let root = tempfile::tempdir()?;
    owner::install(pool).await?;
    let source = "nodes:\n  build:\n    run: 'exit 42'\n    budget: {timeout: 5m}\n";
    let run = owner::start_yaml(pool, PROJECT, "pinned", source, json!({})).await?;
    let shard = sqlx::query_scalar("SELECT shard FROM flow.run WHERE run_id = $1")
        .bind(run)
        .fetch_one(pool)
        .await?;
    let mut driver = Owner::new(
        pool.to_owned(),
        "loss-owner".into(),
        "scheduler".into(),
        StandardPolicy::default(),
    );
    assert!(driver.claim(shard).await?);
    let spaces = Workspaces::new(
        pool.to_owned(),
        MACHINE.into(),
        "workspace-owner".into(),
        root.path().to_owned(),
        None,
    )
    .await?;
    spaces.heartbeat().await?;
    driver.tick().await?;
    assert!(spaces.tick().await?);
    driver.tick().await?;

    let reference: String = sqlx::query_scalar(
        "SELECT c.sandbox_ref FROM flow.scope c JOIN flow.step s USING (run_id, execution, machine)
         WHERE c.run_id = $1 AND c.machine = $2 AND c.state = 'held'
           AND s.execution = 0 AND s.firing = 1 AND s.attempt = 1
           AND s.queue = 'sandbox' AND s.state = 'queued'",
    )
    .bind(run)
    .bind(MACHINE)
    .fetch_one(pool)
    .await?;
    let workspace = PathBuf::from(reference);
    assert!(workspace.starts_with(root.path()) && workspace.is_dir());
    let sibling = workspace.with_file_name(format!("{run}-e0-s0-i1-backup"));
    fs::create_dir(&sibling)?;
    fs::write(sibling.join("keep"), "unrelated")?;
    assert!(
        steps::claim(pool, "sandbox", "sandbox-b", "other", 30_000)
            .await?
            .is_none()
    );

    let expired = sqlx::query(
        "UPDATE flow.machine SET seen_at = clock_timestamp() - interval '11 minutes'
         WHERE machine = $1 AND lost_at IS NULL",
    )
    .bind(MACHINE)
    .execute(pool)
    .await?;
    assert_eq!(expired.rows_affected(), 1);
    assert_eq!(machines::sweep(pool, 1).await?, 1);
    assert_eq!(machines::sweep(pool, 1).await?, 0);
    driver.tick().await?;

    let report = owner::inspect(pool, PROJECT, run).await?;
    assert_eq!(report["status"], "failed", "{report}");
    assert_eq!(report["active"], json!([]));
    let outcomes = report["outcomes"]
        .as_array()
        .ok_or("missing replayed outcomes")?;
    assert_eq!(outcomes.len(), 1);
    assert_eq!(outcomes[0]["node"], "build");
    assert_eq!(outcomes[0]["attempts"], 1);
    assert_eq!(outcomes[0]["status"], json!(Status::Failure));
    assert_eq!(outcomes[0]["class"], "workspace_lost");

    assert!(workspace.is_dir());
    assert!(!spaces.tick().await?);
    assert!(!workspace.try_exists()?);
    assert_eq!(fs::read_to_string(sibling.join("keep"))?, "unrelated");
    assert!(
        steps::claim(pool, "sandbox", MACHINE, "returned", 30_000)
            .await?
            .is_none()
    );
    driver.tick().await?;
    let settled: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM flow.machine WHERE machine = $2 AND lost_at IS NULL)
            AND (SELECT count(*) = 1 AND bool_and(state = 'done') FROM flow.step WHERE run_id = $1)
            AND NOT EXISTS (SELECT 1 FROM flow.scope WHERE run_id = $1
                            AND (state IN ('acquiring', 'held', 'releasing') OR sandbox_ref IS NOT NULL))
            AND NOT EXISTS (SELECT 1 FROM flow.timer WHERE run_id = $1)
            AND NOT EXISTS (SELECT 1 FROM flow.inbox WHERE run_id = $1 AND applied_at IS NULL)",
    )
    .bind(run)
    .bind(MACHINE)
    .fetch_one(pool)
    .await?;
    assert!(settled);
    assert_eq!(owner::inspect(pool, PROJECT, run).await?, report);
    Ok(())
}
