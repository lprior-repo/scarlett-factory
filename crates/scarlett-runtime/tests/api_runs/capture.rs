use crate::support::{TestResult, pool, pool_without_lineage, request, scope};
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
async fn final_capture_persists_without_the_lineage_table() -> TestResult {
    let pool = pool_without_lineage().await?;
    let project = scope("capture-without-lineage")?;
    let run = start(&pool, &project, request("no-lineage", "No lineage"))
        .await?
        .id;
    let root = repository()?;
    capture::capture_base(&pool, run, root.path()).await?;
    fs::write(root.path().join("first.txt"), b"changed\n")?;
    assert!(capture::capture_final(&pool, run, root.path()).await?);
    let change = state(&pool, &project, run).await?;
    assert_eq!(change.final_state, ChangeState::Captured);
    assert_eq!(change.final_patch_cut, Some(false));
    assert_eq!(change.final_content_unavailable, Some(false));
    assert_eq!(change.final_ignored_content_present, Some(false));
    let installed: bool =
        sqlx::query_scalar("SELECT to_regclass('public.scarlett_api_run_lineage') IS NOT NULL")
            .fetch_one(&pool)
            .await?;
    assert!(!installed);
    assert!(
        captured(&pool, &project, run)
            .await?
            .starts_with(b"diff --git ")
    );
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

async fn state(
    pool: &sqlx::PgPool,
    project: &Scope,
    run: uuid::Uuid,
) -> Result<run_changes::RunChange, Box<dyn std::error::Error>> {
    Ok(
        run_changes::get(pool, project.org(), project.project(), run)
            .await?
            .ok_or("missing run change state")?,
    )
}

#[tokio::test]
async fn capture_refuses_a_workspace_inside_an_ancestor_repository() -> TestResult {
    let pool = pool().await?;
    let project = scope("ancestor-capture")?;
    let run = start(&pool, &project, request("ancestor", "Ancestor"))
        .await?
        .id;
    let outer = repository()?;
    let nested = outer.path().join("nested");
    fs::create_dir(&nested)?;
    fs::write(outer.path().join("first.txt"), b"outer change\n")?;
    capture::capture_base(&pool, run, &nested).await?;
    let change = state(&pool, &project, run).await?;
    assert_eq!(change.base_state, ChangeState::Unavailable);
    assert!(capture::capture_final(&pool, run, &nested).await?);
    let change = state(&pool, &project, run).await?;
    assert_eq!(change.base_state, ChangeState::Unavailable);
    assert_eq!(change.final_state, ChangeState::Unavailable);
    assert!(change.final_diff_hash.is_none());
    Ok(())
}

#[tokio::test]
async fn capture_reports_renames_deletions_and_unusual_paths() -> TestResult {
    let pool = pool().await?;
    let project = scope("paths-capture")?;
    let run = start(&pool, &project, request("paths", "Paths")).await?.id;
    let root = repository()?;
    let spaced = root.path().join("dir with spaces");
    fs::create_dir(&spaced)?;
    fs::write(spaced.join("café.txt"), b"unicode\n")?;
    fs::write(root.path().join("remove.txt"), b"gone\n")?;
    git(root.path(), &["add", "-A"])?;
    git(root.path(), &["commit", "-qm", "paths"])?;
    capture::capture_base(&pool, run, root.path()).await?;
    assert_eq!(
        state(&pool, &project, run).await?.base_state,
        ChangeState::Captured
    );
    git(root.path(), &["mv", "first.txt", "renamed.txt"])?;
    git(root.path(), &["rm", "-q", "remove.txt"])?;
    fs::write(root.path().join("image.bin"), [0u8, 159, 146, 150])?;
    git(root.path(), &["add", "-A"])?;
    git(root.path(), &["commit", "-qm", "changes"])?;
    assert!(capture::capture_final(&pool, run, root.path()).await?);
    let patch = captured(&pool, &project, run).await?;
    let text = String::from_utf8_lossy(&patch);
    assert!(text.contains("renamed.txt"), "{text}");
    assert!(text.contains("remove.txt"), "{text}");
    assert!(text.contains("image.bin"), "{text}");
    assert!(!text.contains("café.txt"), "{text}");
    assert!(text.contains("similarity index"), "{text}");
    Ok(())
}

#[tokio::test]
async fn capture_marks_an_oversized_workspace_truncated() -> TestResult {
    let pool = pool().await?;
    let project = scope("truncated-capture")?;
    let run = start(&pool, &project, request("truncated", "Truncated"))
        .await?
        .id;
    let root = repository()?;
    capture::capture_base(&pool, run, root.path()).await?;
    let file_bytes = scarlett_runtime::safe_git::fabro_limits().file_bytes;
    let size = usize::try_from(file_bytes.saturating_add(1))?;
    fs::write(root.path().join("large.txt"), vec![b'x'; size])?;
    assert!(capture::capture_final(&pool, run, root.path()).await?);
    let change = state(&pool, &project, run).await?;
    assert_eq!(change.final_state, ChangeState::Captured);
    assert!(change.final_truncated);
    let patch = captured(&pool, &project, run).await?;
    assert!(patch.starts_with(b"diff --git "), "{patch:?}");
    Ok(())
}

#[tokio::test]
async fn capture_reports_a_repository_without_commits_as_unavailable() -> TestResult {
    let pool = pool().await?;
    let project = scope("unborn-capture")?;
    let run = start(&pool, &project, request("unborn", "Unborn"))
        .await?
        .id;
    let root = tempfile::tempdir()?;
    git(root.path(), &["init", "-q"])?;
    fs::write(root.path().join("first.txt"), b"first\n")?;
    capture::capture_base(&pool, run, root.path()).await?;
    let change = state(&pool, &project, run).await?;
    assert_eq!(change.base_state, ChangeState::Unavailable);
    assert!(!change.final_truncated);
    assert!(capture::capture_final(&pool, run, root.path()).await?);
    let change = state(&pool, &project, run).await?;
    assert_eq!(change.final_state, ChangeState::Unavailable);
    assert!(change.final_diff_hash.is_none());
    Ok(())
}
