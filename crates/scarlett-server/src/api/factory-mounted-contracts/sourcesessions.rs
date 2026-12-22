use super::*;

const REPOSITORY_ID: &str = "5c000000-0000-4000-8000-0000000000e1";
const FACTORY_PROJECT_ID: &str = "5c000000-0000-4000-8000-0000000000c1";
const CONNECTION_ID: &str = "5c000000-0000-4000-8000-0000000000d1";
const SOURCE_REPOSITORY_ID: &str = "5c000000-0000-4000-8000-0000000000b1";
async fn source_control_router(fx: &Fixture) -> TestResult<Router> {
    sqlx::raw_sql(include_str!(
        "../../../../../verification/legacy-rust/parity/sql/web-project-source-control-fixtures.sql"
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

    sqlx::query(
        "INSERT INTO source_control_sessions \
         (id, session_id, project_repository_id, factory_project_id, org_id, user_id, branch, base_branch, title, visibility, created_at, updated_at) \
         VALUES ($1::uuid, $2, $3, $4, 'local', $5, $6, 'main', $7, $8, now(), now())",
    )
    .bind("5c000000-0000-4000-8000-0000000000fb")
    .bind("sc-fixture-session-private-other")
    .bind(REPOSITORY_ID)
    .bind(FACTORY_PROJECT_ID)
    .bind("other")
    .bind("feature/private-other")
    .bind("Private session")
    .bind("private")
    .execute(&fx.pool)
    .await?;

    let (status, listed) = send(&router, Method::GET, &path, None).await?;
    assert_eq!(status, StatusCode::OK, "{listed}");
    assert_eq!(listed["sessions"].as_array().map(Vec::len), Some(1));
    assert_eq!(
        listed["sessions"][0]["sessionId"],
        "sc-fixture-session-local"
    );
    assert_eq!(listed["sessions"][0]["branch"], "feature/one");
    assert_eq!(listed["sessions"][0]["title"], "Session one");
    assert!(
        listed["sessions"]
            .as_array()
            .is_some_and(|sessions| sessions
                .iter()
                .all(|session| { session["sessionId"] != "sc-fixture-session-private-other" })),
        "private session owned by another user was exposed: {listed}"
    );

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
async fn source_control_session_read_after_unlink_and_relink_does_not_restore_retired_session()
-> TestResult {
    let fx = fixture().await?;
    let router = source_control_router(&fx).await?;
    let old_sessions_path = format!("/web/source-control/projects/{REPOSITORY_ID}/sessions");

    let (status, before_unlink) = send(&router, Method::GET, &old_sessions_path, None).await?;
    assert_eq!(status, StatusCode::OK, "{before_unlink}");
    assert_eq!(before_unlink["sessions"].as_array().map(Vec::len), Some(1));
    assert_eq!(
        before_unlink["sessions"][0]["sessionId"],
        "sc-fixture-session-local"
    );

    let (status, deleted) = send(
        &router,
        Method::DELETE,
        &format!("/web/factory/projects/{FACTORY_PROJECT_ID}/repositories/{REPOSITORY_ID}"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::NO_CONTENT, "{deleted}");

    let (status, retired_link_read) = send(&router, Method::GET, &old_sessions_path, None).await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{retired_link_read}");
    assert_eq!(retired_link_read["error"], "Project repository not found");
    let sessions_after_unlink: i64 =
        sqlx::query_scalar("SELECT count(*) FROM source_control_sessions WHERE session_id = $1")
            .bind("sc-fixture-session-local")
            .fetch_one(&fx.pool)
            .await?;
    assert_eq!(sessions_after_unlink, 0);
    let session_repositories_after_unlink: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM source_control_session_repositories WHERE session_id = $1",
    )
    .bind("sc-fixture-session-local")
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(session_repositories_after_unlink, 0);

    let (status, relinked) = send(
        &router,
        Method::POST,
        &format!("/web/factory/projects/{FACTORY_PROJECT_ID}/source-control-connections/{CONNECTION_ID}/repositories"),
        Some(json!({
            "repositoryId": SOURCE_REPOSITORY_ID,
            "branch": "main",
            "selectIntake": false
        })),
    )
    .await?;
    assert_eq!(status, StatusCode::CREATED, "{relinked}");
    let new_repository_id = relinked["projectRepository"]["id"]
        .as_str()
        .ok_or("relinked repository omitted id")?;
    let new_sessions_path = format!("/web/source-control/projects/{new_repository_id}/sessions");
    let (status, after_relink) = send(&router, Method::GET, &new_sessions_path, None).await?;
    assert_eq!(status, StatusCode::OK, "{after_relink}");
    assert_eq!(after_relink["sessions"].as_array().map(Vec::len), Some(0));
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
