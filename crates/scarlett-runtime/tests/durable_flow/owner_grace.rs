use std::path::Path;

use scarlett_flow::{
    Event,
    engine::{Outcome, Status, Target},
};
use scarlett_runtime::flow::{
    owner::{self, Owner, StandardPolicy},
    steps::{Job, failure, results, workspace::Workspaces},
    store::{projects, steps, types::StepKey},
};
use serde_json::json;

const PROJECT: &str = "owner-grace";
const MACHINE: &str = "grace-machine";
const SOURCE: &str = r#"nodes:
  work:
    run: work
    budget: {timeout: 5m}
    next: cleanup
  cleanup:
    run: cleanup
    run_on_cancel: true
    if: ${{ scope_cancelled }}
"#;

#[tokio::test]
#[ignore]
async fn expired_cancel_grace_fences_worker_and_preserves_cleanup_failure()
-> Result<(), Box<dyn std::error::Error>> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    let run = owner::start_yaml(pool, PROJECT, "cancel", SOURCE, json!({})).await?;
    let shard = sqlx::query_scalar("SELECT shard FROM flow.run WHERE run_id = $1")
        .bind(run)
        .fetch_one(pool)
        .await?;
    let mut driver = Owner::new(
        pool.to_owned(),
        "grace-owner".into(),
        MACHINE.into(),
        StandardPolicy::default(),
    );
    assert!(driver.claim(shard).await?);
    let root = tempfile::tempdir()?;
    let spaces = Workspaces::new(
        pool.to_owned(),
        MACHINE.into(),
        "grace-spaces".into(),
        root.path().join("workspaces"),
        None,
    )
    .await?;
    spaces.heartbeat().await?;
    driver.tick().await?;
    assert!(spaces.tick().await?);
    driver.tick().await?;
    let work = steps::claim(pool, "sandbox", MACHINE, "busy-worker", 30_000)
        .await?
        .ok_or("work was not committed")?;
    let key = StepKey {
        run_id: run,
        execution: 0,
        firing: 1,
        attempt: 1,
    };
    assert_eq!(work.key, key);
    assert!(work.signal.is_none());
    let job: Job = serde_json::from_str(&work.body)?;
    assert_eq!(job.node, "work");
    let workspace = Path::new(job.workspace.as_deref().ok_or("missing workspace")?);
    assert!(workspace.is_dir());

    assert!(owner::control(pool, PROJECT, run, "stop", &Event::Cancel(Target::Root)).await?);
    driver.tick().await?;
    assert_eq!(
        steps::renew(pool, &work, 30_000).await?.as_deref(),
        Some("cancel")
    );
    let expired = sqlx::query(
        "UPDATE flow.timer SET due_at = clock_timestamp() - interval '1 second'
         WHERE run_id = $1 AND execution = $2 AND firing = $3 AND attempt = $4
           AND kind = 'cancel_grace'",
    )
    .bind(run)
    .bind(key.execution)
    .bind(key.firing)
    .bind(key.attempt)
    .execute(pool)
    .await?;
    assert_eq!(expired.rows_affected(), 1);
    assert!(!steps::acknowledge_cancel(pool, &work).await?);
    driver.tick().await?;
    let killed: bool = sqlx::query_scalar(
        "SELECT state = 'dropped' AND signal = 'kill' AND claimed_by IS NULL AND claim_until IS NULL
         FROM flow.step WHERE run_id = $1 AND firing = 1 AND attempt = 1",
    )
    .bind(run)
    .fetch_one(pool)
    .await?;
    assert!(killed);
    assert_eq!(steps::renew(pool, &work, 30_000).await?, None);
    let late = results::finish(key, Outcome::new(Status::Success, json!("late")))?;
    assert!(!steps::complete(pool, &work, &late).await?);
    assert!(!steps::acknowledge_kill(pool, &work).await?);

    let cleanup = steps::claim(pool, "sandbox", MACHINE, "cleanup-worker", 30_000)
        .await?
        .ok_or("cancelled work did not route to cleanup")?;
    assert_eq!(cleanup.key, StepKey { firing: 2, ..key });
    assert!(cleanup.signal.is_none());
    let cleanup_job: Job = serde_json::from_str(&cleanup.body)?;
    assert_eq!(cleanup_job.node, "cleanup");
    assert_eq!(cleanup_job.workspace, job.workspace);
    assert!(workspace.is_dir());
    let body = results::finish(cleanup.key, failure("cleanup_failed"))?;
    assert!(steps::complete(pool, &cleanup, &body).await?);
    driver.tick().await?;
    assert_eq!(
        projects::status(pool, PROJECT, run).await?.as_deref(),
        Some("cancelled")
    );
    assert!(spaces.tick().await?);
    assert!(!workspace.exists());

    let report = owner::inspect(pool, PROJECT, run).await?;
    assert_eq!(report["errors"], json!([]));
    assert_eq!(report["active"], json!([]));
    let outcomes = report["outcomes"].as_array().ok_or("missing outcomes")?;
    assert_eq!(outcomes.len(), 2);
    assert_eq!(outcomes[0]["node"], "work");
    assert_eq!(outcomes[0]["status"], "cancelled");
    assert_eq!(outcomes[1]["node"], "cleanup");
    assert_eq!(outcomes[1]["status"], "failure");
    assert_eq!(outcomes[1]["class"], "cleanup_failed");
    let remaining: (i64, i64, i64, i64) = sqlx::query_as(
        "SELECT
            (SELECT count(*) FROM flow.step WHERE run_id = $1 AND
             (state IN ('queued', 'running') OR claimed_by IS NOT NULL OR claim_until IS NOT NULL
              OR local_lease IS NOT NULL OR signal IS NOT NULL)),
            (SELECT count(*) FROM flow.timer WHERE run_id = $1),
            (SELECT count(*) FROM flow.scope WHERE run_id = $1 AND state <> 'released'),
            (SELECT count(*) FROM flow.inbox WHERE run_id = $1 AND
             (applied_at IS NULL OR dedupe_key = 'step:0:1:1'))",
    )
    .bind(run)
    .fetch_one(pool)
    .await?;
    assert_eq!(remaining, (0, 0, 0, 0));
    Ok(())
}
