use super::*;

#[tokio::test]
async fn catalogue_lists_published_memory_without_disclosing_other_agents_or_projects() -> TestResult {
    let fx = fixture().await?;
    let router = stored_router(&fx).await?;
    for (id, memory) in [
        ("catalogue-owned", json!({"type":"inline","config":{"options":{"lastMessages":14,"readOnly":true}}})),
        ("catalogue-private", json!({"options":{"lastMessages":15}})),
        ("catalogue-orphan", json!({"options":{"lastMessages":17}})),
        ("catalogue-foreign", json!({"options":{"lastMessages":16}})),
        ("catalogue-reference", json!({"type":"id","memoryId":"unregistered"})),
    ] {
        let (status, body) = send(&router, Method::POST, "/api/stored/agents", Some(json!({
            "id":id,"name":id,"instructions":"A catalogue fixture.",
            "model":{"provider":"openai","name":"gpt-4o-mini"},"autoPublish":true,"memory":memory
        }))).await?;
        assert_eq!(status, StatusCode::OK, "{body}");
    }
    sqlx::query(r#"UPDATE scarlett_agents SET "authorId"='other',visibility='private' WHERE id='catalogue-private'"#)
        .execute(&fx.pool).await?;
    sqlx::query(r#"UPDATE scarlett_agents SET "authorId"=NULL,visibility='private' WHERE id='catalogue-orphan'"#)
        .execute(&fx.pool).await?;
    let foreign = uuid::Uuid::parse_str("15000000-0000-4000-8000-000000000002")?;
    for table in ["scarlett_agents", "scarlett_agent_versions"] {
        let key = if table == "scarlett_agents" { "id" } else { r#""agentId""# };
        sqlx::query(&format!("UPDATE {table} SET project_id=$1 WHERE {key}='catalogue-foreign'"))
            .bind(foreign).execute(&fx.pool).await?;
    }
    let (status, body) = send(&router, Method::GET, "/api/memory/configurations", None).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let entries = body["configurations"].as_array().ok_or("memory catalogue is not an array")?;
    let ids: Vec<_> = entries.iter().filter_map(|entry| entry["agentId"].as_str()).collect();
    assert_eq!(ids, ["code-agent", "catalogue-owned"]);
    assert_eq!(entries[1]["options"], json!({"lastMessages":14,"readOnly":true}));
    assert!(entries[1]["versionId"].as_str().is_some_and(|id| !id.is_empty()));
    assert!(body["nextCursor"].is_null());
    let (status, after) = send(&router, Method::GET, "/api/memory/configurations?after=catalogue-owned", None).await?;
    assert_eq!(status, StatusCode::OK, "{after}");
    assert_eq!(after["configurations"], json!([]));
    Ok(())
}
