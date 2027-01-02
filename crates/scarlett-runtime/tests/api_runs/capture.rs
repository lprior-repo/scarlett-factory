use crate::support::{TestResult, pool, pool_without_lineage, request, scope};
use scarlett_runtime::api_runs::{
    Scope,
    blobs::{BlobStore, RunScope},
    capture,
    git_materializer::{self, PinnedProvenance},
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

async fn record_pin(
    pool: &sqlx::PgPool,
    project: &Scope,
    run: uuid::Uuid,
    base_commit: &str,
) -> Result<PinnedProvenance, Box<dyn std::error::Error>> {
    let provenance = PinnedProvenance::new(
        run,
        "https://example.invalid/acme/project.git".to_owned(),
        "main".to_owned(),
        base_commit.to_owned(),
        None,
    )?;
    let mut transaction = pool.begin().await?;
    git_materializer::record_provenance_in(&mut transaction, project, run, &provenance).await?;
    transaction.commit().await?;
    Ok(provenance)
}

async fn lineage(
    pool: &sqlx::PgPool,
    project: &Scope,
    run: uuid::Uuid,
) -> Result<Option<(String, String, String, String)>, Box<dyn std::error::Error>> {
    Ok(sqlx::query_as(
        "SELECT repository, base_branch, base_commit, run_branch
         FROM public.scarlett_api_run_lineage
         WHERE org_id = $1 AND project_id = $2 AND run_id = $3",
    )
    .bind(project.org())
    .bind(project.project())
    .bind(run)
    .fetch_optional(pool)
    .await?)
}

async fn base_detail(
    pool: &sqlx::PgPool,
    project: &Scope,
    run: uuid::Uuid,
) -> Result<Option<String>, Box<dyn std::error::Error>> {
    Ok(sqlx::query_scalar(
        "SELECT base_detail FROM public.scarlett_api_run_changes
         WHERE org = $1 AND project_id = $2 AND run_id = $3",
    )
    .bind(project.org())
    .bind(project.project())
    .bind(run)
    .fetch_one(pool)
    .await?)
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
async fn matching_pin_records_base_and_verified_lineage_together() -> TestResult {
    let pool = pool().await?;
    let project = scope("matching-pin")?;
    let run = start(&pool, &project, request("matching-pin", "Matching pin"))
        .await?
        .id;
    let root = repository()?;
    let sha = scarlett_runtime::safe_git::head(root.path())
        .await?
        .ok_or("missing repository HEAD")?;
    let pin = record_pin(&pool, &project, run, &sha).await?;
    assert_eq!(
        capture::capture_base(&pool, run, root.path()).await?,
        capture::BaseCaptureOutcome::Accepted
    );
    let change = state(&pool, &project, run).await?;
    assert_eq!(change.base_state, ChangeState::Captured);
    assert_eq!(change.base_commit.as_deref(), Some(sha.as_str()));
    let stored = lineage(&pool, &project, run)
        .await?
        .ok_or("missing verified lineage")?;
    assert_eq!(stored.0, pin.repository);
    assert_eq!(stored.1, pin.base_branch);
    assert_eq!(stored.2, pin.base_commit);
    assert_eq!(stored.3, pin.run_branch);
    fs::write(root.path().join("first.txt"), b"changed\n")?;
    assert!(capture::capture_final(&pool, run, root.path()).await?);
    assert!(
        captured(&pool, &project, run)
            .await?
            .starts_with(b"diff --git ")
    );
    Ok(())
}

#[tokio::test]
async fn mismatched_pin_marks_base_unavailable_without_lineage() -> TestResult {
    let pool = pool().await?;
    let project = scope("mismatched-pin")?;
    let run = start(&pool, &project, request("mismatched-pin", "Mismatched pin"))
        .await?
        .id;
    let root = repository()?;
    let sha = scarlett_runtime::safe_git::head(root.path())
        .await?
        .ok_or("missing repository HEAD")?;
    let pinned = "0000000000000000000000000000000000000001";
    assert_ne!(sha, pinned);
    record_pin(&pool, &project, run, pinned).await?;
    assert_eq!(
        capture::capture_base(&pool, run, root.path()).await?,
        capture::BaseCaptureOutcome::PinnedCheckoutRejected
    );
    let change = state(&pool, &project, run).await?;
    assert_eq!(change.base_state, ChangeState::Unavailable);
    assert_eq!(change.base_commit, None);
    let detail = base_detail(&pool, &project, run).await?;
    assert!(
        detail
            .as_deref()
            .is_some_and(|detail| detail.contains("does not match pinned base commit"))
    );
    assert_eq!(lineage(&pool, &project, run).await?, None);
    assert_eq!(
        capture::capture_base(&pool, run, root.path()).await?,
        capture::BaseCaptureOutcome::PinnedCheckoutRejected
    );
    fs::write(root.path().join("first.txt"), b"changed\n")?;
    assert!(capture::capture_final(&pool, run, root.path()).await?);
    let change = state(&pool, &project, run).await?;
    assert_eq!(change.final_state, ChangeState::Unavailable);
    assert_eq!(change.final_diff_hash, None);
    Ok(())
}

#[tokio::test]
async fn pinned_repository_without_commits_is_unavailable() -> TestResult {
    let pool = pool().await?;
    let project = scope("pinned-unborn")?;
    let run = start(&pool, &project, request("pinned-unborn", "Pinned unborn"))
        .await?
        .id;
    let root = tempfile::tempdir()?;
    git(root.path(), &["init", "-q"])?;
    fs::write(root.path().join("first.txt"), b"first\n")?;
    record_pin(
        &pool,
        &project,
        run,
        "0000000000000000000000000000000000000001",
    )
    .await?;
    assert_eq!(
        capture::capture_base(&pool, run, root.path()).await?,
        capture::BaseCaptureOutcome::PinnedCheckoutRejected
    );
    let change = state(&pool, &project, run).await?;
    assert_eq!(change.base_state, ChangeState::Unavailable);
    assert!(
        base_detail(&pool, &project, run)
            .await?
            .as_deref()
            .is_some_and(|detail| detail.contains("could not be verified"))
    );
    assert_eq!(lineage(&pool, &project, run).await?, None);
    assert!(capture::capture_final(&pool, run, root.path()).await?);
    assert_eq!(
        state(&pool, &project, run).await?.final_state,
        ChangeState::Unavailable
    );
    Ok(())
}

#[tokio::test]
async fn foreign_provenance_does_not_pin_the_run_checkout() -> TestResult {
    let pool = pool().await?;
    let project = scope("foreign-pin")?;
    let run = start(&pool, &project, request("foreign-pin", "Foreign pin"))
        .await?
        .id;
    let root = repository()?;
    let sha = scarlett_runtime::safe_git::head(root.path())
        .await?
        .ok_or("missing repository HEAD")?;
    let foreign = Scope::new("other-org", "foreign-pin")?;
    let foreign_run = start(&pool, &foreign, request("foreign-pin", "Foreign pin"))
        .await?
        .id;
    record_pin(
        &pool,
        &foreign,
        foreign_run,
        "0000000000000000000000000000000000000001",
    )
    .await?;
    assert_eq!(
        git_materializer::get_provenance(&pool, &project, run).await?,
        None
    );
    assert!(
        git_materializer::get_provenance(&pool, &foreign, foreign_run)
            .await?
            .is_some()
    );
    capture::capture_base(&pool, run, root.path()).await?;
    let change = state(&pool, &project, run).await?;
    assert_eq!(change.base_state, ChangeState::Captured);
    assert_eq!(change.base_commit.as_deref(), Some(sha.as_str()));
    assert_eq!(lineage(&pool, &project, run).await?, None);
    Ok(())
}

#[tokio::test]
async fn conflicting_lineage_rolls_back_the_matching_pinned_base() -> TestResult {
    let pool = pool().await?;
    let project = scope("conflicting-lineage")?;
    let run = start(
        &pool,
        &project,
        request("conflicting-lineage", "Conflicting lineage"),
    )
    .await?
    .id;
    let root = repository()?;
    let sha = scarlett_runtime::safe_git::head(root.path())
        .await?
        .ok_or("missing repository HEAD")?;
    let pin = record_pin(&pool, &project, run, &sha).await?;
    sqlx::query(
        "INSERT INTO public.scarlett_api_run_lineage
         (org_id, project_id, run_id, repository, base_branch, base_commit, run_branch)
         VALUES ($1, $2, $3, $4, $5, $6, $7)",
    )
    .bind(project.org())
    .bind(project.project())
    .bind(run)
    .bind("https://example.invalid/acme/other.git")
    .bind(&pin.base_branch)
    .bind(&pin.base_commit)
    .bind(&pin.run_branch)
    .execute(&pool)
    .await?;
    assert!(
        capture::capture_base(&pool, run, root.path())
            .await
            .is_err()
    );
    let stored = sqlx::query_scalar::<_, String>(
        "SELECT base_state FROM public.scarlett_api_run_changes
         WHERE org = $1 AND project_id = $2 AND run_id = $3",
    )
    .bind(project.org())
    .bind(project.project())
    .bind(run)
    .fetch_one(&pool)
    .await?;
    assert_eq!(stored, "pending");
    let stored = lineage(&pool, &project, run)
        .await?
        .ok_or("missing original lineage")?;
    assert_eq!(stored.0, "https://example.invalid/acme/other.git");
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
    let file_bytes = scarlett_runtime::safe_git::run_api_limits().file_bytes;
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
