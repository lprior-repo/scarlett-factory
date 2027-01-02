use super::*;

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
