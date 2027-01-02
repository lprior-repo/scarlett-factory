use super::*;

#[tokio::test]
async fn malformed_stored_context_schema_is_rejected_before_execution() -> TestResult {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let fixture = Fixture::start(&db.url()).await?;
    let agent = "invalid-context-schema-agent";
    fixture.seed(config(agent)).await?;
    sqlx::query(
        r#"UPDATE scarlett_agent_versions SET "requestContextSchema"=$1
           WHERE org_id='local' AND project_id=$2::uuid AND "agentId"=$3"#,
    )
    .bind(json!("invalid"))
    .bind(PROJECT)
    .bind(agent)
    .execute(&fixture.pool)
    .await?;
    let (status, body) = fixture
        .send(
            Method::POST,
            RESPONSES,
            Some(OWNER),
            Some(json!({"agent_id":agent,"input":"Hello","requestContext":{}})),
        )
        .await?;
    assert_eq!(status, StatusCode::NOT_IMPLEMENTED, "{body}");
    assert!(body.to_string().contains("requestContextSchema"), "{body}");
    Ok(())
}
