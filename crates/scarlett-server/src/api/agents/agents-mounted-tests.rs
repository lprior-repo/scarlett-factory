use std::{error::Error, str::FromStr};

use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Method, Request, StatusCode, header},
};
use replay_db_rs::{ReplayDb, ToolPaths};
use serde_json::{Value, json};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use tower::ServiceExt;

struct Fixture {
    router: Router,
    _db: ReplayDb,
}

async fn fixture() -> Result<Fixture, Box<dyn Error + Send + Sync>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let mut storage = crate::units::agent_controller::test_support::storage_at(&db.url());
    crate::fresh_schema::ensure_public_schema(&mut *storage.pool.acquire().await?).await?;
    sqlx::query("INSERT INTO projects (id, org_id, created_by, name) VALUES ('00000000-0000-4000-8000-000000000001', 'local', 'local', 'Read fixture')")
        .execute(&storage.pool)
        .await?;
    sqlx::raw_sql(
        r#"INSERT INTO scarlett_agents
           (id, status, "activeVersionId", "authorId", visibility, "createdAt", "updatedAt", org_id, project_id)
           VALUES ('mounted-read-only-agent', 'published', 'mounted-read-only-version',
                   'local', 'private', now(), now(), 'local', '00000000-0000-4000-8000-000000000001');
           INSERT INTO scarlett_agent_versions
           (id, "agentId", "versionNumber", name, instructions, model, skills, "createdAt", org_id, project_id)
           VALUES ('mounted-read-only-version', 'mounted-read-only-agent', 1,
                   'Mounted Read Only', 'Read only', '{}'::jsonb,
                   '{"mounted-read-skill":{"strategy":"latest"}}'::jsonb, now(), 'local', '00000000-0000-4000-8000-000000000001');
           INSERT INTO scarlett_skills
           (id, status, "activeVersionId", "authorId", visibility, "createdAt", "updatedAt", org_id, project_id)
           VALUES ('mounted-read-skill', 'published', 'mounted-read-skill-version',
                   'local', 'private', now(), now(), 'local', '00000000-0000-4000-8000-000000000001');
           INSERT INTO scarlett_skill_versions
           (id, "skillId", "versionNumber", name, description, instructions, tree, "createdAt", org_id, project_id)
           VALUES ('mounted-read-skill-version', 'mounted-read-skill', 1,
                   'mounted-read-skill', 'Mounted skill', 'Use mounted skill',
                   '{"entries":["SKILL.md"]}'::jsonb, now(), 'local', '00000000-0000-4000-8000-000000000001');"#,
    )
    .execute(&storage.pool)
    .await?;
    let options =
        PgConnectOptions::from_str(&db.url())?.options([("default_transaction_read_only", "on")]);
    storage.pool = PgPoolOptions::new()
        .max_connections(2)
        .connect_with(options)
        .await?;
    let router = crate::units::test_app(storage);
    Ok(Fixture { router, _db: db })
}

async fn send(
    router: &Router,
    method: Method,
    uri: &str,
    body: Option<Value>,
) -> Result<(StatusCode, Value), Box<dyn Error + Send + Sync>> {
    let builder = Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method(method)
        .uri(uri)
        .header("origin", "http://localhost")
        .header(header::HOST, "localhost")
        .header("x-scarlett-project", "00000000-0000-4000-8000-000000000001");
    let request = match body {
        Some(value) => builder
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(value.to_string()))?,
        None => builder.body(Body::empty())?,
    };
    let response = router.clone().oneshot(request).await?;
    let status = response.status();
    let bytes = to_bytes(response.into_body(), 1_048_576).await?;
    let body = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    Ok((status, body))
}

async fn get(
    router: &Router,
    uri: &str,
) -> Result<(StatusCode, Value), Box<dyn Error + Send + Sync>> {
    send(router, Method::GET, uri, None).await
}

async fn post(
    router: &Router,
    uri: &str,
    body: Value,
) -> Result<(StatusCode, Value), Box<dyn Error + Send + Sync>> {
    send(router, Method::POST, uri, Some(body)).await
}

#[tokio::test]
async fn agent_reads_never_initialize_schema() -> Result<(), Box<dyn Error + Send + Sync>> {
    let fixture = fixture().await?;

    let (status, body) = get(&fixture.router, "/api/agents").await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body["mounted-read-only-agent"]["id"],
        json!("mounted-read-only-agent")
    );

    let (status, body) = get(&fixture.router, "/api/agents/mounted-read-only-agent").await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["activeVersionId"], json!("mounted-read-only-version"));

    let (status, body) = get(
        &fixture.router,
        "/api/agents/mounted-read-only-agent/plans/file?path=.scarlettcode/plans/missing.md",
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert_eq!(body["error"], json!("Plan capability not found"));

    let (status, body) = get(
        &fixture.router,
        "/api/agents/mounted-read-only-agent/skills/mounted-read-skill",
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["name"], json!("mounted-read-skill"));

    let (status, body) = post(
        &fixture.router,
        "/api/agents/workflow-builder/tools/list-available-workflows/execute",
        json!({"data": {}}),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body["workflows"].is_array());
    Ok(())
}
