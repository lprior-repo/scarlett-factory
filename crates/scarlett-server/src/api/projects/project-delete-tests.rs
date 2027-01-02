use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Method, Request, StatusCode},
};
use replay_db_rs::{ReplayDb, ToolPaths};
use serde_json::{Value, json};
use std::error::Error;
use tower::ServiceExt;

use crate::units::agent_controller::test_support::storage_at;

const PROJECT: &str = "b2000000-0000-4000-8000-000000000001";
const ORGANIZATION: &str = "local";

async fn delete_project(
    router: &Router,
    project: &str,
) -> Result<(StatusCode, Value), Box<dyn Error>> {
    let request = Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method(Method::DELETE)
        .uri(format!("/web/factory/projects/{project}"))
        .header("origin", "http://localhost")
        .header("host", "localhost")
        .body(Body::empty())?;
    let response = router.clone().oneshot(request).await?;
    let status = response.status();
    let body = to_bytes(response.into_body(), 65_536).await?;
    Ok((status, serde_json::from_slice(&body).unwrap_or(Value::Null)))
}

async fn project_exists(
    storage: &crate::units::ProjectReads,
    project: &str,
) -> Result<bool, Box<dyn Error>> {
    let exists: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM projects WHERE org_id = $1 AND id = $2::uuid)",
    )
    .bind(ORGANIZATION)
    .bind(project)
    .fetch_one(&storage.pool)
    .await?;
    Ok(exists)
}

#[tokio::test]
async fn delete_removes_project_and_reports_unknown_projects_as_not_found()
-> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let storage = storage_at(&db.url());
    crate::fresh_schema::ensure_public_schema(&mut *storage.pool.acquire().await?).await?;
    db.apply(&format!(
        "INSERT INTO projects (id, org_id, created_by, name, created_at, updated_at) \
         VALUES ('{PROJECT}', 'local', 'local', 'Delete fixture', now(), now());"
    ))
    .await?;
    let router = crate::units::test_app(storage.clone());

    let (status, body) = delete_project(&router, PROJECT).await?;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    assert!(
        !project_exists(&storage, PROJECT).await?,
        "project should be deleted"
    );

    let (missing_status, missing_body) = delete_project(&router, PROJECT).await?;
    assert_eq!(missing_status, StatusCode::NOT_FOUND, "{missing_body}");
    assert_eq!(missing_body["error"], json!("Project not found"));

    let (invalid_status, invalid_body) = delete_project(&router, "not-a-uuid").await?;
    assert_eq!(invalid_status, StatusCode::NOT_FOUND, "{invalid_body}");

    Ok(())
}
