use super::*;

#[tokio::test]
async fn restart_does_not_change_experiment_moved_to_another_project() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    seed_experiment(&pool, "restart-race", "ds", "race", "pending", 1, 0, 0, "2026-01-04 00:00:00", None).await?;

    let mut guard = pool.begin().await?;
    sqlx::query("UPDATE scarlett_experiments SET \"projectId\"=$1 WHERE id='restart-race'")
        .bind(FOREIGN_PROJECT_ID)
        .execute(&mut *guard)
        .await?;
    let blocker: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut *guard)
        .await?;
    let request_router = router.clone();
    let request = tokio::spawn(async move {
        path_request(&request_router, Method::POST, "/api/datasets/ds/experiments", json!({"id":"restart-race","start":false}))
            .await
            .map_err(|error| error.to_string())
    });
    let mut waiting = false;
    for _ in 0..200 {
        waiting = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM pg_stat_activity WHERE $1 = ANY(pg_blocking_pids(pid)))")
            .bind(blocker)
            .fetch_one(&pool)
            .await?;
        if waiting {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    assert!(waiting, "restart must reach the locked experiment");
    guard.commit().await?;
    let _ = request.await??;
    let persisted: (String, String) = sqlx::query_as("SELECT status,\"projectId\" FROM scarlett_experiments WHERE id='restart-race'")
        .fetch_one(&pool)
        .await?;
    assert_eq!(persisted, ("pending".to_string(), FOREIGN_PROJECT_ID.to_string()));
    Ok(())
}
