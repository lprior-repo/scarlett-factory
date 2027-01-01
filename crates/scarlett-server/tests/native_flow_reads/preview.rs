use super::*;

async fn preview(
    client: &reqwest::Client,
    base: &str,
    project: Uuid,
    source: &str,
) -> anyhow::Result<reqwest::Response> {
    Ok(client
        .post(format!("{base}/api/flow/{project}/preview"))
        .header("origin", base)
        .json(&json!({"source": source}))
        .send()
        .await?)
}

async fn persisted(pool: &PgPool) -> anyhow::Result<Value> {
    Ok(sqlx::query_scalar(
        "SELECT jsonb_build_object(
            'graphs', (SELECT count(*) FROM flow.graph),
            'runs', (SELECT count(*) FROM flow.run),
            'records', (SELECT count(*) FROM flow.record),
            'inbox', (SELECT count(*) FROM flow.inbox),
            'steps', (SELECT count(*) FROM flow.step))",
    )
    .fetch_one(pool)
    .await?)
}

#[tokio::test(flavor = "multi_thread")]
async fn native_preview_is_scoped_private_validated_and_read_only() -> anyhow::Result<()> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let home = tempfile::tempdir()?;
    let (server, client, base) = server(&db, &home, None).await?;
    let pool = PgPool::connect(&db.url()).await?;
    let runs = seed(&pool).await?;
    let before = persisted(&pool).await?;
    let source = "nodes: {preview_only_node: {step: noop}}\n";
    let response = preview(&client, &base, runs.project, source).await?;
    assert_eq!(response.status(), reqwest::StatusCode::OK);
    assert_eq!(response.headers()["cache-control"], "no-store");
    assert!(
        response.headers()["content-type"]
            .to_str()?
            .starts_with("application/json")
    );
    let body: Value = response.json().await?;
    let object = body
        .as_object()
        .ok_or_else(|| anyhow::anyhow!("preview response must be an object"))?;
    assert_eq!(object.len(), 1);
    let html = body["html"]
        .as_str()
        .ok_or_else(|| anyhow::anyhow!("preview requires HTML"))?;
    assert!(html.contains("<svg"));
    assert!(html.contains("preview_only_node"));
    assert_eq!(persisted(&pool).await?, before);
    let invalid = preview(&client, &base, runs.project, "nodes: [").await?;
    assert_eq!(invalid.status(), reqwest::StatusCode::UNPROCESSABLE_ENTITY);
    let oversized = "x".repeat(1_048_577);
    let rejected = preview(&client, &base, runs.project, &oversized).await?;
    assert_eq!(rejected.status(), reqwest::StatusCode::PAYLOAD_TOO_LARGE);
    for project in [runs.foreign_project, Uuid::new_v4()] {
        let rejected = preview(&client, &base, project, source).await?;
        assert_eq!(rejected.status(), reqwest::StatusCode::NOT_FOUND);
    }
    let missing_origin = client
        .post(format!("{base}/api/flow/{}/preview", runs.project))
        .header("sec-fetch-site", "same-origin")
        .json(&json!({"source": source}))
        .send()
        .await?;
    assert_eq!(missing_origin.status(), reqwest::StatusCode::UNAUTHORIZED);
    assert_eq!(persisted(&pool).await?, before);
    pool.close().await;
    drop(server);
    Ok(())
}
