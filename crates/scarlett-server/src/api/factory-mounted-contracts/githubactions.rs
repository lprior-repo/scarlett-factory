use super::*;

#[tokio::test]
async fn unconfigured_github_webhook_is_hidden_without_writing_project_or_repository_rows()
-> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let before: (i64, i64, i64) = sqlx::query_as(
        "SELECT \
            (SELECT count(*) FROM factory_projects), \
            (SELECT count(*) FROM factory_project_source_control_connections), \
            (SELECT count(*) FROM factory_project_repositories)",
    )
    .fetch_one(&fx.pool)
    .await?;

    let (status, _, body) = raw(
        &router,
        Method::POST,
        "/web/github/webhook",
        Some(json!({
            "action":"opened",
            "issue":{"number":731,"title":"Synthetic webhook fixture"},
            "repository":{"full_name":"fixture/repository"}
        })),
    )
    .await?;

    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body.as_ref(), b"404 Not Found");
    let after: (i64, i64, i64) = sqlx::query_as(
        "SELECT \
            (SELECT count(*) FROM factory_projects), \
            (SELECT count(*) FROM factory_project_source_control_connections), \
            (SELECT count(*) FROM factory_project_repositories)",
    )
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(after, before);
    Ok(())
}
