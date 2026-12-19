use super::*;

const PROJECT_ID: &str = "c7100000-0000-4000-8000-000000000001";

async fn insert_project(fx: &Fixture, name: &str) -> TestResult {
    sqlx::query(
        "INSERT INTO factory_projects (id, org_id, created_by, name, created_at, updated_at) \
         VALUES ($1::uuid, 'local', 'local', $2, now(), now())",
    )
    .bind(PROJECT_ID)
    .bind(name)
    .execute(&fx.pool)
    .await?;
    Ok(())
}

#[tokio::test]
async fn mounted_project_collection_lists_persisted_project_data() -> TestResult {
    let fx = fixture().await?;
    insert_project(&fx, "Collection contract project").await?;
    let router = router_for(&fx).await?;

    let (status, body) = send(&router, Method::GET, "/web/factory/projects", None).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let projects = body["projects"]
        .as_array()
        .ok_or("projects response did not contain an array")?;
    let project = projects
        .iter()
        .find(|project| project["id"] == PROJECT_ID)
        .ok_or("inserted project missing from collection")?;
    assert_eq!(project["name"], "Collection contract project");
    assert_eq!(project["orgId"], "local");
    assert_eq!(project["repositories"], json!([]));
    Ok(())
}

#[tokio::test]
async fn mounted_project_detail_returns_the_selected_persisted_project() -> TestResult {
    let fx = fixture().await?;
    insert_project(&fx, "Detail contract project").await?;
    let router = router_for(&fx).await?;

    let (status, body) = send(
        &router,
        Method::GET,
        &format!("/web/factory/projects/{PROJECT_ID}"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["project"]["id"], PROJECT_ID);
    assert_eq!(body["project"]["name"], "Detail contract project");
    assert_eq!(body["project"]["orgId"], "local");
    Ok(())
}

#[tokio::test]
async fn mounted_project_patch_updates_and_returns_project_fields() -> TestResult {
    let fx = fixture().await?;
    insert_project(&fx, "Before patch").await?;
    let router = router_for(&fx).await?;

    let (status, body) = send(
        &router,
        Method::PATCH,
        &format!("/web/factory/projects/{PROJECT_ID}"),
        Some(json!({"name":"After patch", "description":"Persisted through mounted route"})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["project"]["id"], PROJECT_ID);
    assert_eq!(body["project"]["name"], "After patch");
    assert_eq!(
        body["project"]["description"],
        "Persisted through mounted route"
    );

    let persisted = sqlx::query_as::<_, (String, Option<String>)>(
        "SELECT name, description FROM factory_projects WHERE id = $1::uuid AND org_id = 'local'",
    )
    .bind(PROJECT_ID)
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(persisted.0, "After patch");
    assert_eq!(
        persisted.1.as_deref(),
        Some("Persisted through mounted route")
    );
    Ok(())
}

#[tokio::test]
async fn mounted_project_delete_removes_project_and_it_is_no_longer_readable() -> TestResult {
    let fx = fixture().await?;
    insert_project(&fx, "Project to delete").await?;
    let router = router_for(&fx).await?;

    let (status, body) = send(
        &router,
        Method::DELETE,
        &format!("/web/factory/projects/{PROJECT_ID}"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    assert!(body.is_null());

    let remaining: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM factory_projects WHERE id = $1::uuid AND org_id = 'local')",
    )
    .bind(PROJECT_ID)
    .fetch_one(&fx.pool)
    .await?;
    assert!(!remaining, "deleted project remained in storage");

    let (status, body) = send(
        &router,
        Method::GET,
        &format!("/web/factory/projects/{PROJECT_ID}"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert_eq!(body["error"], "Project not found");
    Ok(())
}
