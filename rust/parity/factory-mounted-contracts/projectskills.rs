use super::*;

const PROJECT_ID: &str = "a1000000-0000-4000-8000-000000000001";
const OTHER_PROJECT_ID: &str = "a1000000-0000-4000-8000-000000000002";
const PROJECT_SKILL: &str = "parity-mounted-route-skill";

async fn insert_project(pool: &sqlx::PgPool, project_id: &str, name: &str) -> TestResult {
    sqlx::query(
        "INSERT INTO factory_projects (id, org_id, created_by, name, created_at, updated_at) \
         VALUES ($1::uuid, 'local', 'local', $2, now(), now())",
    )
    .bind(project_id)
    .bind(name)
    .execute(pool)
    .await?;
    Ok(())
}

fn project_skill_content(description: &str, body: &str) -> String {
    format!("---\nname: {PROJECT_SKILL}\ndescription: {description}\n---\n{body}")
}

#[tokio::test]
async fn mounted_skill_catalog_and_project_writes_round_trip_isolated_content() -> TestResult {
    let fx = fixture().await?;
    insert_project(&fx.pool, PROJECT_ID, "Mounted skill route fixture").await?;
    insert_project(&fx.pool, OTHER_PROJECT_ID, "Mounted skill scope fixture").await?;
    let router = router_for(&fx).await?;

    let (status, global_catalog) = send(&router, Method::GET, "/web/factory/skills", None).await?;
    assert_eq!(status, StatusCode::OK, "{global_catalog}");
    let global_skills = global_catalog["skills"]
        .as_array()
        .ok_or("skills is not an array")?;
    assert!(
        global_skills
            .iter()
            .any(|skill| skill["name"] == "factory-plan")
    );
    assert_eq!(global_catalog.get("canEdit"), None);

    let create_path = format!("/web/factory/projects/{PROJECT_ID}/skills");
    let initial = project_skill_content("Original project helper", "Original cobalt procedure.");
    let (status, created) = send(
        &router,
        Method::POST,
        &create_path,
        Some(json!({"name": PROJECT_SKILL, "content": initial})),
    )
    .await?;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    assert_eq!(created["skill"]["name"], PROJECT_SKILL);
    assert_eq!(created["skill"]["description"], "Original project helper");
    assert_eq!(created["skill"]["content"], "Original cobalt procedure.");
    assert_eq!(created["skill"]["origin"], "project");

    let catalog_path = format!("/web/factory/skills?projectId={PROJECT_ID}");
    let (status, catalog) = send(&router, Method::GET, &catalog_path, None).await?;
    assert_eq!(status, StatusCode::OK, "{catalog}");
    assert_eq!(catalog["canEdit"], true);
    let listed = catalog["skills"]
        .as_array()
        .and_then(|skills| skills.iter().find(|skill| skill["name"] == PROJECT_SKILL))
        .ok_or("new project skill missing from project catalog")?;
    assert_eq!(listed["description"], "Original project helper");
    assert_eq!(listed["content"], "Original cobalt procedure.");

    let (status, other_catalog) = send(
        &router,
        Method::GET,
        &format!("/web/factory/skills?projectId={OTHER_PROJECT_ID}"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{other_catalog}");
    assert!(
        other_catalog["skills"]
            .as_array()
            .is_some_and(|skills| skills.iter().all(|skill| skill["name"] != PROJECT_SKILL))
    );

    let named_path = format!("{create_path}/{PROJECT_SKILL}");
    let revised = project_skill_content("Revised project helper", "Revised indigo procedure.");
    let (status, updated) = send(
        &router,
        Method::PUT,
        &named_path,
        Some(json!({"content": revised})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{updated}");
    assert_eq!(updated["skill"]["name"], PROJECT_SKILL);
    assert_eq!(updated["skill"]["description"], "Revised project helper");
    assert_eq!(updated["skill"]["content"], "Revised indigo procedure.");

    let (status, catalog) = send(&router, Method::GET, &catalog_path, None).await?;
    assert_eq!(status, StatusCode::OK, "{catalog}");
    let listed = catalog["skills"]
        .as_array()
        .and_then(|skills| skills.iter().find(|skill| skill["name"] == PROJECT_SKILL))
        .ok_or("updated project skill missing from project catalog")?;
    assert_eq!(listed["description"], "Revised project helper");
    assert_eq!(listed["content"], "Revised indigo procedure.");

    let (status, deleted) = send(&router, Method::DELETE, &named_path, None).await?;
    assert_eq!(status, StatusCode::OK, "{deleted}");
    assert_eq!(deleted["skill"], Value::Null);

    let (status, catalog) = send(&router, Method::GET, &catalog_path, None).await?;
    assert_eq!(status, StatusCode::OK, "{catalog}");
    assert!(
        catalog["skills"]
            .as_array()
            .is_some_and(|skills| skills.iter().all(|skill| skill["name"] != PROJECT_SKILL))
    );
    Ok(())
}

#[tokio::test]
async fn mounted_controller_skill_prepare_and_invoke_reject_unavailable_sessions() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let session_id = "a1000000-0000-4000-8000-000000000099";
    let body = Some(json!({"sessionId":session_id,"name":"factory-plan","arguments":"{}"}));

    for action in ["prepare", "invoke"] {
        let path = format!("/web/agent-controller/code/skills/{action}");
        let (status, response) = send(&router, Method::POST, &path, body.clone()).await?;
        assert_eq!(status, StatusCode::FORBIDDEN, "{action}: {response}");
        assert_eq!(response["error"], "session_forbidden");
        assert_eq!(response["message"], "Session access denied.");
    }
    Ok(())
}
