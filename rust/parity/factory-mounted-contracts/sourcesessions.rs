use super::*;

const REPOSITORY_ID: &str = "5c000000-0000-4000-8000-0000000000e1";
async fn source_control_router(fx: &Fixture) -> TestResult<Router> {
    sqlx::raw_sql(include_str!(
        "../sql/web-project-source-control-fixtures.sql"
    ))
    .execute(&fx.pool)
    .await?;
    Ok(integration_router(fx, &["github", "gitlab"]))
}

#[tokio::test]
async fn source_control_project_sessions_read_create_and_persist_in_local_database() -> TestResult {
    let fx = fixture().await?;
    let router = source_control_router(&fx).await?;
    let path = format!("/web/source-control/projects/{REPOSITORY_ID}/sessions");

    let (status, listed) = send(&router, Method::GET, &path, None).await?;
    assert_eq!(status, StatusCode::OK, "{listed}");
    assert_eq!(listed["sessions"].as_array().map(Vec::len), Some(1));
    assert_eq!(
        listed["sessions"][0]["sessionId"],
        "sc-fixture-session-local"
    );
    assert_eq!(listed["sessions"][0]["branch"], "feature/one");
    assert_eq!(listed["sessions"][0]["title"], "Session one");

    let (status, created) = send(
        &router,
        Method::POST,
        &path,
        Some(json!({
            "sessionId": "a1000000-0000-4000-8000-000000000099",
            "branch": "feature/mounted-evidence",
            "baseBranch": "main",
            "title": "Mounted route evidence",
            "visibility": "org"
        })),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{created}");
    assert_eq!(
        created["session"]["sessionId"],
        "a1000000-0000-4000-8000-000000000099"
    );
    assert_eq!(created["session"]["projectRepositoryId"], REPOSITORY_ID);
    assert_eq!(created["session"]["branch"], "feature/mounted-evidence");
    assert_eq!(created["session"]["baseBranch"], "main");
    assert_eq!(created["session"]["title"], "Mounted route evidence");

    let persisted = sqlx::query_as::<_, (String, String, String, String)>(
        "SELECT session_id, project_repository_id, branch, title \
         FROM source_control_sessions WHERE session_id = $1",
    )
    .bind("a1000000-0000-4000-8000-000000000099")
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(persisted.0, "a1000000-0000-4000-8000-000000000099");
    assert_eq!(persisted.1, REPOSITORY_ID);
    assert_eq!(persisted.2, "feature/mounted-evidence");
    assert_eq!(persisted.3, "Mounted route evidence");

    let (status, listed_after_create) = send(&router, Method::GET, &path, None).await?;
    assert_eq!(status, StatusCode::OK, "{listed_after_create}");
    assert_eq!(
        listed_after_create["sessions"].as_array().map(Vec::len),
        Some(2)
    );
    assert!(
        listed_after_create["sessions"]
            .as_array()
            .is_some_and(|sessions| {
                sessions.iter().any(|session| {
                    session["sessionId"] == "a1000000-0000-4000-8000-000000000099"
                        && session["branch"] == "feature/mounted-evidence"
                })
            })
    );
    Ok(())
}

#[tokio::test]
async fn source_control_project_settings_read_post_and_confirm_database_update() -> TestResult {
    let fx = fixture().await?;
    let router = source_control_router(&fx).await?;
    let path = format!("/web/source-control/projects/{REPOSITORY_ID}/settings");

    let (status, settings) = send(&router, Method::GET, &path, None).await?;
    assert_eq!(status, StatusCode::OK, "{settings}");
    assert_eq!(
        settings,
        json!({"setupCommand":"make setup","teardownCommand":"make teardown"})
    );

    let (status, updated) = send(
        &router,
        Method::POST,
        &path,
        Some(json!({"setupCommand":"make verify","teardownCommand":null})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{updated}");
    assert_eq!(
        updated,
        json!({"setupCommand":"make verify","teardownCommand":null})
    );

    let (status, persisted) = send(&router, Method::GET, &path, None).await?;
    assert_eq!(status, StatusCode::OK, "{persisted}");
    assert_eq!(persisted, updated);
    let row = sqlx::query_as::<_, (Option<String>, Option<String>)>(
        "SELECT setup_command, teardown_command FROM factory_project_repositories WHERE id = $1::uuid",
    )
    .bind(REPOSITORY_ID)
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(row.0.as_deref(), Some("make verify"));
    assert_eq!(row.1, None);
    Ok(())
}
