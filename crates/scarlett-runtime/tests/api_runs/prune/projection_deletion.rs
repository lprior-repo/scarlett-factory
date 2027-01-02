use super::*;

#[tokio::test]
async fn deleted_run_stays_absent_from_later_project_lists() -> TestResult {
    let pool = pool().await?;
    let scope = scope("demo")?;
    let run = finished(&pool, &scope, "deleted-projection").await?;
    assert!(project_runs(&pool, scope.org(), scope.project()).await?.iter().any(|row| row.id() == run));
    assert_eq!(prune_run(&pool, scope.org(), scope.project(), run).await?, Pruned::Removed);
    for _ in 0..2 {
        assert!(!project_runs(&pool, scope.org(), scope.project()).await?.iter().any(|row| row.id() == run));
    }
    Ok(())
}
