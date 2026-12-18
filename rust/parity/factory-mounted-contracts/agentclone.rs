use super::*;

const SOURCE_ID: &str = "mounted-agentclone-source";
const CLONE_ID: &str = "mounted-agentclone-copy";

async fn create_source(router: &Router) -> TestResult<Value> {
    let (status, agent) = send(
        router,
        Method::POST,
        "/api/stored/agents",
        Some(json!({
            "id":SOURCE_ID,
            "name":"Mounted clone source",
            "description":"A stored source agent",
            "instructions":"Keep the original instructions.",
            "model":{"provider":"openai","name":"gpt-4o-mini","temperature":0.4},
            "tools":{"lookup":{}},
            "defaultOptions":{"maxSteps":5,"toolChoice":"auto"},
            "metadata":{"source":"mounted-contract"}
        })),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{agent}");
    Ok(agent)
}

async fn row_counts(pool: &sqlx::PgPool, id: &str) -> TestResult<(i64, i64)> {
    let agents = sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM mastra_agents WHERE id=$1")
        .bind(id)
        .fetch_one(pool)
        .await?;
    let versions = sqlx::query_scalar::<_, i64>(
        "SELECT COUNT(*) FROM mastra_agent_versions WHERE \"agentId\"=$1",
    )
    .bind(id)
    .fetch_one(pool)
    .await?;
    Ok((agents, versions))
}

#[tokio::test]
async fn agent_clone_creates_and_reads_back_a_private_stored_snapshot() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let source = create_source(&router).await?;

    let (status, cloned) = send(
        &router,
        Method::POST,
        &format!("/api/agents/{SOURCE_ID}/clone"),
        Some(json!({
            "newId":"Mounted Agentclone Copy",
            "newName":"Cloned agent",
            "metadata":{"copied":true},
            "authorId":"body-author-must-not-own"
        })),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{cloned}");
    assert_eq!(cloned["id"], CLONE_ID);
    assert_eq!(cloned["name"], "Cloned agent");
    assert_eq!(cloned["description"], "A stored source agent");
    assert_eq!(cloned["instructions"], "Keep the original instructions.");
    assert_eq!(cloned["model"]["provider"], "openai");
    assert_eq!(cloned["model"]["name"], "gpt-4o-mini");
    assert_eq!(cloned["model"]["temperature"], 0.4);
    assert_eq!(cloned["tools"], json!({"lookup":{}}));
    assert_eq!(cloned["defaultOptions"]["maxSteps"], 5);
    assert_eq!(cloned["metadata"], json!({"copied":true}));
    assert_eq!(cloned["status"], "published");
    assert_eq!(cloned["visibility"], "private");
    assert_ne!(cloned["authorId"], "body-author-must-not-own");
    assert_ne!(cloned["resolvedVersionId"], source["resolvedVersionId"]);

    let (read_status, readback) = send(
        &router,
        Method::GET,
        &format!("/api/stored/agents/{CLONE_ID}"),
        None,
    )
    .await?;
    assert_eq!(read_status, StatusCode::OK, "{readback}");
    assert_eq!(readback, cloned);
    assert_eq!(row_counts(&fx.pool, CLONE_ID).await?, (1, 1));
    Ok(())
}

#[tokio::test]
async fn agent_clone_failures_leave_agent_and_version_rows_unchanged() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    create_source(&router).await?;
    let before_source = row_counts(&fx.pool, SOURCE_ID).await?;

    let (invalid_status, invalid) = send(
        &router,
        Method::POST,
        &format!("/api/agents/{SOURCE_ID}/clone"),
        Some(json!({"newId":42})),
    )
    .await?;
    assert_eq!(invalid_status, StatusCode::BAD_REQUEST, "{invalid}");
    assert_eq!(
        row_counts(&fx.pool, "mounted-agentclone-invalid").await?,
        (0, 0)
    );

    let (missing_status, missing) = send(
        &router,
        Method::POST,
        "/api/agents/no-such-mounted-agent/clone",
        Some(json!({"newId":"mounted-agentclone-missing-source"})),
    )
    .await?;
    assert_eq!(missing_status, StatusCode::NOT_FOUND, "{missing}");
    assert_eq!(
        row_counts(&fx.pool, "mounted-agentclone-missing-source").await?,
        (0, 0)
    );

    let (first_status, first) = send(
        &router,
        Method::POST,
        &format!("/api/agents/{SOURCE_ID}/clone"),
        Some(json!({"newId":CLONE_ID})),
    )
    .await?;
    assert_eq!(first_status, StatusCode::OK, "{first}");
    let before_duplicate = row_counts(&fx.pool, CLONE_ID).await?;
    let (duplicate_status, duplicate) = send(
        &router,
        Method::POST,
        &format!("/api/agents/{SOURCE_ID}/clone"),
        Some(json!({"newId":CLONE_ID})),
    )
    .await?;
    assert_eq!(duplicate_status, StatusCode::CONFLICT, "{duplicate}");
    assert_eq!(row_counts(&fx.pool, CLONE_ID).await?, before_duplicate);
    assert_eq!(row_counts(&fx.pool, SOURCE_ID).await?, before_source);
    Ok(())
}
