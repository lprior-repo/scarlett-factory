use crate::support::{TestResult, pool, request, scope};
use scarlett_runtime::api_runs::{
    Scope,
    blobs::{BlobStore, RunScope},
    capture,
    run_changes::{self, ChangeState},
    start,
};
use std::{fs, path::Path, process::Command};

fn git(workspace: &Path, arguments: &[&str]) -> Result<(), Box<dyn std::error::Error>> {
    let status = Command::new("git")
        .arg("-C")
        .arg(workspace)
        .args(arguments)
        .status()?;
    assert!(status.success());
    Ok(())
}

fn repository() -> Result<tempfile::TempDir, Box<dyn std::error::Error>> {
    let root = tempfile::tempdir()?;
    git(root.path(), &["init", "-q"])?;
    git(root.path(), &["config", "user.name", "Capture Test"])?;
    git(
        root.path(),
        &["config", "user.email", "capture@example.invalid"],
    )?;
    fs::write(root.path().join("first.txt"), b"first\n")?;
    fs::write(root.path().join("second.txt"), b"second\n")?;
    git(root.path(), &["add", "first.txt", "second.txt"])?;
    git(root.path(), &["commit", "-qm", "base"])?;
    Ok(root)
}

async fn captured(
    pool: &sqlx::PgPool,
    project: &Scope,
    run: uuid::Uuid,
) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    let change = run_changes::get(pool, project.org(), project.project(), run)
        .await?
        .ok_or("missing run change state")?;
    assert_eq!(change.base_state, ChangeState::Captured);
    assert_eq!(change.final_state, ChangeState::Captured);
    let hash = change.final_diff_hash.ok_or("missing final diff hash")?;
    BlobStore::new(pool.clone())
        .read(RunScope::new(project.org(), project.project(), run), &hash)
        .await?
        .ok_or_else(|| "missing final diff blob".into())
}

#[tokio::test]
async fn final_capture_runs_before_finish_and_stores_only_the_complete_patch() -> TestResult {
    let pool = pool().await?;
    let project = scope("capture")?;
    let run = start(&pool, &project, request("capture", "Capture"))
        .await?
        .id;
    let root = repository()?;
    capture::capture_base(&pool, run, root.path()).await?;
    fs::write(root.path().join("first.txt"), b"changed\n")?;
    fs::write(
        root.path().join("second.txt"),
        [b"caf".as_slice(), &[0xe9], b"\n".as_slice()].concat(),
    )?;
    assert!(capture::capture_final(&pool, run, root.path()).await?);
    let finished_at = sqlx::query_scalar::<_, Option<chrono::DateTime<chrono::Utc>>>(
        "SELECT finished_at FROM flow.run WHERE run_id = $1",
    )
    .bind(run)
    .fetch_one(&pool)
    .await?;
    assert!(finished_at.is_none());
    let patch = captured(&pool, &project, run).await?;
    assert!(patch.starts_with(b"diff --git "));
    assert_eq!(
        patch
            .windows(11)
            .filter(|window| *window == b"diff --git ")
            .count(),
        2
    );
    assert!(patch.contains(&0xe9));
    assert!(!patch.starts_with(b":"));
    assert!(capture::capture_final(&pool, run, root.path()).await?);
    assert_eq!(captured(&pool, &project, run).await?, patch);
    Ok(())
}

#[tokio::test]
async fn final_capture_accepts_an_unchanged_workspace() -> TestResult {
    let pool = pool().await?;
    let project = scope("empty-capture")?;
    let run = start(&pool, &project, request("empty", "Empty")).await?.id;
    let root = repository()?;
    capture::capture_base(&pool, run, root.path()).await?;
    assert!(capture::capture_final(&pool, run, root.path()).await?);
    assert!(captured(&pool, &project, run).await?.is_empty());
    Ok(())
}
