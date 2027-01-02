use scarlett_runtime::flow::store::recovery_evidence::{self, Identity};
use serde_json::json;

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn retained_observation_rejects_changed_result_and_identity() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let run = super::seed_run(pool, "recovery-evidence", "one", "{}", 1, "{}", None).await?;
    let digest: String = sqlx::query_scalar("SELECT encode(graph_digest, 'hex') FROM flow.run WHERE project_id=$1 AND run_id=$2")
        .bind("recovery-evidence").bind(run).fetch_one(pool).await?;
    let identity = Identity {
        build: "build-1".into(),
        digest,
        seed: 42,
        inputs: json!({"request": "one"}),
        faults: json!(["restart"]),
        reproducer: "replay --seed 42".into(),
    };
    recovery_evidence::capture(pool, "recovery-evidence", run, &identity).await?;
    recovery_evidence::verify(pool, "recovery-evidence", run, &identity).await?;
    assert!(recovery_evidence::verify(pool, "other-project", run, &identity).await.is_err());
    let mut altered = identity.clone();
    altered.seed = 43;
    assert!(recovery_evidence::verify(pool, "recovery-evidence", run, &altered).await.is_err());
    sqlx::query("UPDATE flow.run SET result=$1 WHERE project_id=$2 AND run_id=$3")
        .bind(b"changed".as_slice()).bind("recovery-evidence").bind(run).execute(pool).await?;
    assert!(recovery_evidence::verify(pool, "recovery-evidence", run, &identity).await.is_err());
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn recovery_claim_command_rejects_divergence() -> Result<(), Box<dyn std::error::Error>> {
    use sqlx::ConnectOptions;
    use std::process::Stdio;
    use tokio::process::Command;

    let db = super::fixture().await?;
    let project = "recovery-command";
    let run = super::seed_run(&db.pool, project, "one", "{}", 1, "{}", None).await?;
    let digest: String = sqlx::query_scalar("SELECT encode(graph_digest, 'hex') FROM flow.run WHERE project_id=$1 AND run_id=$2")
        .bind(project).bind(run).fetch_one(&db.pool).await?;
    let directory = tempfile::tempdir()?;
    let identity = directory.path().join("identity.json");
    std::fs::write(&identity, serde_json::to_vec(&Identity {
        build: "build-1".into(), digest, seed: 42,
        inputs: json!({"request": "one"}), faults: json!(["restart"]),
        reproducer: "replay --seed 42".into(),
    })?)?;
    let url = db.pool.connect_options().to_url_lossy();
    let run_id = run.to_string();
    let invoke = |action: &str| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_scarlett-flow"));
        command.env("DATABASE_URL", url.as_str())
            .args([action, "--project", project, "--run", &run_id, "--identity"])
            .arg(&identity).stdin(Stdio::null()).kill_on_drop(true);
        command
    };
    assert!(invoke("capture-recovery").output().await?.status.success());
    let verified = invoke("verify-recovery").output().await?;
    assert!(verified.status.success());
    let output: serde_json::Value = serde_json::from_slice(&verified.stdout)?;
    assert_eq!(output["accepted"], true);
    sqlx::query("UPDATE flow.run SET result=$1 WHERE project_id=$2 AND run_id=$3")
        .bind(b"changed".as_slice()).bind(project).bind(run).execute(&db.pool).await?;
    assert!(!invoke("verify-recovery").output().await?.status.success());
    Ok(())
}
