use super::*;

const PROJECT_ID: &str = "a1000000-0000-4000-8000-000000000001";
const OTHER_PROJECT_ID: &str = "a1000000-0000-4000-8000-000000000002";
const PROJECT_SKILL: &str = "fixture-mounted-route-skill";

async fn insert_project(pool: &sqlx::PgPool, project_id: &str, name: &str) -> TestResult {
    sqlx::query(
        "INSERT INTO projects (id, org_id, created_by, name, created_at, updated_at) \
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
async fn mounted_named_project_skill_rejects_unsupported_methods_without_deleting() -> TestResult {
    let fx = fixture().await?;
    insert_project(&fx.pool, PROJECT_ID, "Unsupported skill method fixture").await?;
    let router = router_for(&fx).await?;
    let collection_path = format!("/web/factory/projects/{PROJECT_ID}/skills");
    let named_path = format!("{collection_path}/{PROJECT_SKILL}");
    let content = project_skill_content(
        "Protected skill",
        "Keep this content after rejected methods.",
    );
    let (status, created) = send(
        &router,
        Method::POST,
        &collection_path,
        Some(json!({"name":PROJECT_SKILL,"content":content})),
    )
    .await?;
    assert_eq!(status, StatusCode::CREATED, "{created}");

    // The request gate fronts the router: outside the contract's PUT and DELETE it answers
    // with its plain-text 404, so none of these reach the handler.
    for method in [Method::POST, Method::PATCH] {
        let (status, _, body) = raw(&router, method.clone(), &named_path, None).await?;
        assert_eq!(
            status,
            StatusCode::NOT_FOUND,
            "{method}: {}",
            String::from_utf8_lossy(&body)
        );
    }
    let request = Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method(Method::GET)
        .uri(named_path.as_str())
        .header("origin", "http://localhost")
        .header(header::HOST, "localhost")
        .header(header::ACCEPT, "application/json")
        .body(Body::empty())?;
    let response = tower::ServiceExt::oneshot(router.clone(), request).await?;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);

    // The handler refuses them as well: it once treated every method but PUT as DELETE.
    let mut storage = crate::units::agent_controller::test_support::storage_at(&fx.url);
    storage.pool = fx.pool.clone();
    let handler = Router::new()
        .route(
            "/web/factory/projects/{id}/skills/{name}",
            axum::routing::any(crate::units::skill_write_routes::named),
        )
        .layer(axum::Extension(storage));
    for method in [Method::GET, Method::POST, Method::PATCH] {
        let (status, response) = send(&handler, method.clone(), &named_path, None).await?;
        assert_eq!(
            status,
            StatusCode::METHOD_NOT_ALLOWED,
            "{method}: {response}"
        );
        assert_eq!(response, json!({"error":"method not allowed"}), "{method}");
    }

    let (status, catalog) = send(
        &router,
        Method::GET,
        &format!("/web/factory/skills?projectId={PROJECT_ID}"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{catalog}");
    let persisted = catalog["skills"]
        .as_array()
        .and_then(|skills| skills.iter().find(|skill| skill["name"] == PROJECT_SKILL))
        .ok_or("rejected method deleted the project skill")?;
    assert_eq!(persisted["description"], "Protected skill");
    assert_eq!(
        persisted["content"],
        "Keep this content after rejected methods."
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
