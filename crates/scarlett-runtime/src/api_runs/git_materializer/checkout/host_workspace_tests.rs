use super::*;

#[tokio::test]
async fn commit_preserves_body_and_one_terminal_newline() -> Result<(), Box<dyn std::error::Error>> {
    crate::sandbox::bwrap::ensure_isolated_root().map_err(std::io::Error::other)?;
    let root = tempfile::tempdir()?;
    let workspace = root.path().join("workspace");
    initialize_empty(&workspace).await?;
    let limits = Limits::new()?;
    let message = crate::run_start::checkout::commit_message::format(
        "Initial commit", Some("Description here\r\n\r\n"), &[],
    )?;
    commit(&workspace, &limits, &message).await?;
    let object = run_workspace_git(&workspace, &limits, &["cat-file", "-p", "HEAD"]).await?;
    let object = std::str::from_utf8(&object)?;
    let (_, message) = object.split_once("\n\n").ok_or("missing commit message")?;
    assert_eq!(message, "Initial commit\n\nDescription here\n");
    Ok(())
}

#[tokio::test]
async fn checkpoint_identity_is_recoverable_after_commit_before_record() -> Result<(), Box<dyn std::error::Error>> {
    crate::sandbox::bwrap::ensure_isolated_root().map_err(std::io::Error::other)?;
    let root = tempfile::tempdir()?;
    let workspace = root.path().join("workspace");
    initialize_empty(&workspace).await?;
    let stage = crate::api_runs::stage_checkpoints::StageAttempt {
        run_id: uuid::Uuid::new_v4(), execution: 2, firing: 4, attempt: 1,
    };
    assert!(find_checkpoint(&workspace, stage).await?.is_none());
    fs::write(workspace.join("result"), b"completed")?;
    let committed = checkpoint_local(&workspace, stage, None).await?;
    let limits = Limits::new()?;
    let object = run_workspace_git(&workspace, &limits, &["cat-file", "-p", &committed.1]).await?;
    let object = std::str::from_utf8(&object)?;
    let (_, message) = object.split_once("\n\n").ok_or("missing commit message")?;
    assert_eq!(message, format!(
        "Record stage checkpoint\n\nStage execution 2, firing 4, attempt 1\n\nRun-Id: {}\nExecution: 2\nFiring: 4\nAttempt: 1\n",
        stage.run_id,
    ));
    assert_eq!(find_checkpoint(&workspace, stage).await?, Some(committed));
    let other = crate::api_runs::stage_checkpoints::StageAttempt { attempt: 2, ..stage };
    assert!(find_checkpoint(&workspace, other).await?.is_none());
    Ok(())
}

#[tokio::test]
async fn checkpoint_appends_to_existing_trailer_block() -> Result<(), Box<dyn std::error::Error>> {
    crate::sandbox::bwrap::ensure_isolated_root().map_err(std::io::Error::other)?;
    let root = tempfile::tempdir()?;
    let workspace = root.path().join("workspace");
    initialize_empty(&workspace).await?;
    let stage = crate::api_runs::stage_checkpoints::StageAttempt {
        run_id: uuid::Uuid::new_v4(), execution: 2, firing: 4, attempt: 1,
    };
    let committed = checkpoint_local(&workspace, stage, Some("Changes\n\nReviewed-by: A\n")).await?;
    let limits = Limits::new()?;
    let object = run_workspace_git(&workspace, &limits, &["cat-file", "-p", &committed.1]).await?;
    let object = std::str::from_utf8(&object)?;
    let (_, message) = object.split_once("\n\n").ok_or("missing commit message")?;
    assert_eq!(message, format!("Changes\n\nReviewed-by: A\nRun-Id: {}\nExecution: 2\nFiring: 4\nAttempt: 1\n", stage.run_id));
    assert_eq!(find_checkpoint(&workspace, stage).await?, Some(committed));
    Ok(())
}

#[tokio::test]
async fn existing_checkpoint_identity_does_not_change_the_workspace() -> Result<(), Box<dyn std::error::Error>> {
    crate::sandbox::bwrap::ensure_isolated_root().map_err(std::io::Error::other)?;
    let root = tempfile::tempdir()?;
    let workspace = root.path().join("workspace");
    initialize_empty(&workspace).await?;
    let stage = crate::api_runs::stage_checkpoints::StageAttempt {
        run_id: uuid::Uuid::new_v4(), execution: 1, firing: 2, attempt: 3,
    };
    fs::write(workspace.join("result"), b"checkpoint")?;
    let original = checkpoint_local(&workspace, stage, None).await?;
    fs::write(workspace.join("result"), b"later commit")?;
    let later = crate::api_runs::stage_checkpoints::StageAttempt { attempt: 4, ..stage };
    let later_commit = checkpoint_local(&workspace, later, None).await?;
    fs::write(workspace.join("result"), b"uncommitted")?;
    assert_eq!(checkpoint_local(&workspace, stage, None).await?, original);
    assert_eq!(fs::read(workspace.join("result"))?, b"uncommitted");
    let limits = Limits::new()?;
    assert_eq!(head(&workspace, &limits).await?, later_commit.1);
    Ok(())
}

#[tokio::test]
async fn initial_workspace_commit_has_only_a_subject() -> Result<(), Box<dyn std::error::Error>> {
    crate::sandbox::bwrap::ensure_isolated_root().map_err(std::io::Error::other)?;
    let root = tempfile::tempdir()?;
    let workspace = root.path().join("workspace");
    initialize_empty(&workspace).await?;
    let limits = Limits::new()?;
    let object = run_workspace_git(&workspace, &limits, &["cat-file", "-p", "HEAD"]).await?;
    let object = std::str::from_utf8(&object)?;
    let (_, message) = object.split_once("\n\n").ok_or("missing commit message")?;
    assert_eq!(message, "Initialize run workspace\n");
    Ok(())
}

#[tokio::test]
async fn initializes_missing_and_populated_private_workspaces() {
    if !Path::new("/usr/bin/git").is_file()
        || crate::sandbox::bwrap::ensure_isolated_root().is_err()
    {
        return;
    }
    let root = tempfile::tempdir().unwrap();
    let missing = root.path().join("new");
    initialize_empty(&missing).await.unwrap();
    assert!(missing.join(".git").is_dir());
    let populated = root.path().join("populated");
    fs::DirBuilder::new().mode(0o700).create(&populated).unwrap();
    fs::write(populated.join("result.txt"), b"result").unwrap();
    initialize_empty(&populated).await.unwrap();
    let limits = Limits::new().unwrap();
    let content = run_workspace_git(&populated, &limits, &["show", "HEAD:result.txt"]).await.unwrap();
    assert_eq!(content, b"result");
    initialize_empty(&populated).await.unwrap();
}
