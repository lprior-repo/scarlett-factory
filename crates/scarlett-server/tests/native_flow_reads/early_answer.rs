use super::*;

#[tokio::test(flavor = "multi_thread")]
async fn native_answer_can_be_retried_when_the_question_appears() -> anyhow::Result<()> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let home = tempfile::tempdir()?;
    let (_server, client, base) = server(&db, &home, None).await?;
    let pool = PgPool::connect(&db.url()).await?;
    let runs = seed(&pool).await?;
    let path = format!("/api/flow/{}/runs/{}", runs.project, runs.run);
    let body = json!({"execution": 0, "firing": 1, "attempt": 1, "value": "confirmed"});
    let response = client.post(format!("{base}{path}/answer"))
        .header("origin", &base)
        .json(&body)
        .send()
        .await?;
    assert_eq!(response.status(), StatusCode::CONFLICT);
    assert!(response.json::<Value>().await?["error"].as_str().is_some_and(|text| text.contains("retry")));
    drive(&db, runs.run).await?;
    let waiting = execution_report(&client, &base, &path).await?;
    assert_eq!(body, answer(&waiting, "confirmed")?);
    post(&client, &base, &path, &body, StatusCode::ACCEPTED).await?;
    drive(&db, runs.run).await?;
    let report = execution_report(&client, &base, &path).await?;
    assert_eq!(report["status"], "success");
    assert_eq!(single(&report, "outcomes")?["output"], "confirmed");
    pool.close().await;
    Ok(())
}
