use super::*;

#[tokio::test]
async fn workspace_capture_counts_directories_across_sibling_subtrees() -> Result<(), Box<dyn std::error::Error>> {
    let store = BlobStore::new(PgPoolOptions::new().connect_lazy_with(PgConnectOptions::new()));
    let scope = RunScope::new(ORG, PROJECT, Uuid::new_v4());
    let workspace = tempfile::tempdir()?;
    for branch in ["left", "right"] {
        let directory = workspace.path().join(branch);
        std::fs::create_dir(&directory)?;
        for index in 0..4_999 {
            std::fs::create_dir(directory.join(index.to_string()))?;
        }
    }
    let captures = capture_workspace(&store, scope, "verify@1", 1, workspace.path(), 8, 8)
        .await?;
    assert!(captures.is_empty());
    std::fs::create_dir(workspace.path().join("right/extra"))?;
    assert!(matches!(
        capture_workspace(&store, scope, "verify@1", 1, workspace.path(), 8, 8).await,
        Err(BlobError::InvalidEntry)
    ));
    Ok(())
}

#[tokio::test]
async fn capture_storage_rejects_oversized_content_without_writing_it() -> Result<(), Box<dyn std::error::Error>> {
    let fixture = Fixture::new().await?;
    let store = BlobStore::new(fixture.pool.clone());
    let run = Uuid::new_v4();
    fixture.register(run).await?;
    let scope = fixture.scope(run);
    let mut bytes = vec![7; 10 * 1024 * 1024];
    let mut allowed = capture(run, &BlobHash::of(&bytes));
    allowed.size = bytes.len().try_into()?;
    assert!(store.capture_bytes(scope, &allowed, &bytes).await?);
    bytes.push(8);
    let mut oversized = capture(run, &BlobHash::of(&bytes));
    oversized.size = bytes.len().try_into()?;
    let result = store.capture_bytes(scope, &oversized, &bytes).await;
    let captures = store.list_captures(scope).await?;
    let oversized_blob = store.read(scope, &oversized.hash).await?;
    fixture.close().await?;
    assert!(matches!(result, Err(BlobError::InvalidEntry)));
    assert_eq!(captures, [allowed]);
    assert_eq!(oversized_blob, None);
    Ok(())
}
