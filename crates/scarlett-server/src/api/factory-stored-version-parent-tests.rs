use super::{fixture, send};
use axum::{
    Router,
    http::{Method, StatusCode},
};
use replay_db_rs::{ReplayDb, ToolPaths};
use serde_json::{Value, json};
use std::error::Error;

type TestResult<T> = Result<T, Box<dyn Error>>;

async fn create(router: &Router, collection: &str, id: &str, scorer: bool) -> TestResult<String> {
    let body = if scorer {
        json!({"id":id,"name":id,"type":"llm-judge","instructions":id,
            "model":{"provider":"scarlett","name":"openai/fixture-judge"}})
    } else {
        json!({"id":id,"name":id,"content":id})
    };
    let (status, value) = send(router, Method::POST, collection, Some(body)).await?;
    assert_eq!(status, StatusCode::OK, "{value}");
    assert_eq!(value["id"], id);
    Ok(value["resolvedVersionId"]
        .as_str()
        .ok_or("missing resolved version")?
        .to_owned())
}

async fn version(router: &Router, uri: &str, id: &str) -> TestResult<Value> {
    let (status, value) = send(router, Method::GET, uri, None).await?;
    assert_eq!(status, StatusCode::OK, "{value}");
    assert_eq!(value["id"], id);
    Ok(value)
}

async fn verify_pair(router: &Router, collection: &str, scorer: bool) -> TestResult<()> {
    let a = create(router, collection, "version-owner-a", scorer).await?;
    let b = create(router, collection, "version-owner-b", scorer).await?;
    let parent = format!("{collection}/version-owner-a");
    let owned = format!("{parent}/versions/{a}");
    let foreign = format!("{parent}/versions/{b}");
    let other = format!("{collection}/version-owner-b/versions/{b}");
    let before = version(router, &owned, &a).await?;
    let other_before = version(router, &other, &b).await?;
    for (method, uri) in [
        (Method::GET, foreign.clone()),
        (Method::POST, format!("{foreign}/activate")),
        (Method::POST, format!("{foreign}/restore")),
        (Method::DELETE, foreign),
        (
            Method::GET,
            format!("{parent}/versions/compare?from={a}&to={b}"),
        ),
        (
            Method::GET,
            format!("{parent}/versions/compare?from={b}&to={a}"),
        ),
    ] {
        let (status, value) = send(router, method.clone(), &uri, None).await?;
        assert_eq!(status, StatusCode::NOT_FOUND, "{method} {uri}: {value}");
    }
    let (status, versions) = send(router, Method::GET, &format!("{parent}/versions"), None).await?;
    assert_eq!(status, StatusCode::OK, "{versions}");
    assert_eq!(versions["versions"], json!([before]));
    assert_eq!(version(router, &other, &b).await?, other_before);
    let (status, draft) =
        send(router, Method::GET, &format!("{parent}?status=draft"), None).await?;
    assert_eq!(status, StatusCode::OK, "{draft}");
    assert!(draft["activeVersionId"].is_null(), "{draft}");
    let (status, active) = send(router, Method::POST, &format!("{owned}/activate"), None).await?;
    assert_eq!(status, StatusCode::OK, "{active}");
    assert_eq!(active["activeVersionId"], a);
    Ok(())
}

#[tokio::test]
async fn mounted_stored_versions_reject_foreign_parent_reads_and_mutations() -> TestResult<()> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, _) = fixture(&db).await?;
    verify_pair(&router, "/api/stored/prompt-blocks", false).await?;
    verify_pair(&router, "/api/stored/scorers", true).await
}

const FAIL_WORKSPACE_VERSION_INSERT: &str = r#"
    CREATE FUNCTION fail_workspace_version_insert() RETURNS trigger LANGUAGE plpgsql AS $$
    BEGIN
        RAISE EXCEPTION 'test refusal of workspace version insert';
    END $$;
    CREATE TRIGGER fail_workspace_version_insert BEFORE INSERT ON scarlett_workspace_versions
        FOR EACH ROW WHEN (NEW."workspaceId" = 'atomic-workspace-create')
        EXECUTE FUNCTION fail_workspace_version_insert();
"#;

const FAIL_WORKSPACE_PARENT_DELETE: &str = r#"
    CREATE FUNCTION fail_workspace_parent_delete() RETURNS trigger LANGUAGE plpgsql AS $$
    BEGIN
        RAISE EXCEPTION 'test refusal of workspace parent delete';
    END $$;
    CREATE TRIGGER fail_workspace_parent_delete BEFORE DELETE ON scarlett_workspaces
        FOR EACH ROW WHEN (OLD.id = 'atomic-workspace-delete')
        EXECUTE FUNCTION fail_workspace_parent_delete();
"#;

#[tokio::test]
async fn workspace_create_and_delete_roll_back_when_second_write_fails() -> TestResult<()> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;

    sqlx::raw_sql(FAIL_WORKSPACE_VERSION_INSERT)
        .execute(&pool)
        .await?;
    let (status, failure) = send(
        &router,
        Method::POST,
        "/api/stored/workspaces",
        Some(json!({"id":"atomic-workspace-create","name":"Atomic"})),
    )
    .await?;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{failure}");
    let parent_count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM scarlett_workspaces WHERE id='atomic-workspace-create'",
    )
    .fetch_one(&pool)
    .await?;
    let version_count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM scarlett_workspace_versions WHERE \"workspaceId\"='atomic-workspace-create'",
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!((parent_count, version_count), (0, 0));
    sqlx::query("DROP TRIGGER fail_workspace_version_insert ON scarlett_workspace_versions")
        .execute(&pool)
        .await?;
    let (status, created) = send(
        &router,
        Method::POST,
        "/api/stored/workspaces",
        Some(json!({"id":"atomic-workspace-delete","name":"Delete me"})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{created}");
    let (status, first_update) = send(
        &router,
        Method::PATCH,
        "/api/stored/workspaces/atomic-workspace-delete",
        Some(json!({"name":"Delete me v2"})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{first_update}");
    let (status, second_update) = send(
        &router,
        Method::PATCH,
        "/api/stored/workspaces/atomic-workspace-delete",
        Some(json!({"name":"Delete me v3"})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{second_update}");
    let version_ids_before: Vec<String> = sqlx::query_scalar(
        "SELECT id FROM scarlett_workspace_versions WHERE \"workspaceId\"='atomic-workspace-delete' ORDER BY \"versionNumber\"",
    )
    .fetch_all(&pool)
    .await?;
    assert_eq!(version_ids_before.len(), 3);
    assert_eq!(
        version_ids_before.last().map(String::as_str),
        second_update["resolvedVersionId"].as_str()
    );
    sqlx::raw_sql(FAIL_WORKSPACE_PARENT_DELETE)
        .execute(&pool)
        .await?;
    let (status, failure) = send(
        &router,
        Method::DELETE,
        "/api/stored/workspaces/atomic-workspace-delete",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{failure}");
    let (status, retained) = send(
        &router,
        Method::GET,
        "/api/stored/workspaces/atomic-workspace-delete",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{retained}");
    assert_eq!(
        retained["resolvedVersionId"],
        second_update["resolvedVersionId"]
    );
    let version_ids_after: Vec<String> = sqlx::query_scalar(
        "SELECT id FROM scarlett_workspace_versions WHERE \"workspaceId\"='atomic-workspace-delete' ORDER BY \"versionNumber\"",
    )
    .fetch_all(&pool)
    .await?;
    assert_eq!(version_ids_after, version_ids_before);
    let version_count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM scarlett_workspace_versions WHERE \"workspaceId\"='atomic-workspace-delete'",
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(version_count, 3);
    Ok(())
}

#[tokio::test]
async fn workspace_patch_with_unchanged_values_does_not_create_a_version() -> TestResult<()> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    let (status, created) = send(
        &router,
        Method::POST,
        "/api/stored/workspaces",
        Some(json!({"id":"unchanged-workspace","name":"Unchanged","metadata":{"team":"one"}})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{created}");
    let patch = json!({"name":"Updated","metadata":{"team":"two"}});
    let (status, changed) = send(
        &router,
        Method::PATCH,
        "/api/stored/workspaces/unchanged-workspace",
        Some(patch.clone()),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{changed}");
    assert_eq!(changed["name"], "Updated");
    assert_eq!(changed["metadata"], json!({"team":"two"}));
    let version_id = changed["resolvedVersionId"].clone();
    assert_ne!(version_id, created["resolvedVersionId"]);
    let after_change_updated_at: String = sqlx::query_scalar(
        "SELECT \"updatedAt\"::text FROM scarlett_workspaces WHERE id='unchanged-workspace'",
    )
    .fetch_one(&pool)
    .await?;

    let (status, retried) = send(
        &router,
        Method::PATCH,
        "/api/stored/workspaces/unchanged-workspace",
        Some(patch),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{retried}");
    assert_eq!(retried["name"], "Updated");
    assert_eq!(retried["metadata"], json!({"team":"two"}));
    assert_eq!(retried["resolvedVersionId"], version_id);
    let version_count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM scarlett_workspace_versions WHERE \"workspaceId\"='unchanged-workspace'",
    )
    .fetch_one(&pool)
    .await?;
    let after_retry_updated_at: String = sqlx::query_scalar(
        "SELECT \"updatedAt\"::text FROM scarlett_workspaces WHERE id='unchanged-workspace'",
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(version_count, 2);
    assert_eq!(after_retry_updated_at, after_change_updated_at);

    let (status, cleared) = send(
        &router,
        Method::PATCH,
        "/api/stored/workspaces/unchanged-workspace",
        Some(json!({"metadata":{"team":null}})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{cleared}");
    assert_eq!(cleared["metadata"], json!({"team":null}));
    let after_clear_version = cleared["resolvedVersionId"].clone();
    assert_eq!(after_clear_version, version_id);
    let after_clear_updated_at: String = sqlx::query_scalar(
        "SELECT \"updatedAt\"::text FROM scarlett_workspaces WHERE id='unchanged-workspace'",
    )
    .fetch_one(&pool)
    .await?;
    let (status, cleared_retry) = send(
        &router,
        Method::PATCH,
        "/api/stored/workspaces/unchanged-workspace",
        Some(json!({"metadata":{"team":null}})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{cleared_retry}");
    assert_eq!(cleared_retry["resolvedVersionId"], version_id);
    let after_clear_retry_updated_at: String = sqlx::query_scalar(
        "SELECT \"updatedAt\"::text FROM scarlett_workspaces WHERE id='unchanged-workspace'",
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(after_clear_retry_updated_at, after_clear_updated_at);
    let final_version_count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM scarlett_workspace_versions WHERE \"workspaceId\"='unchanged-workspace'",
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(final_version_count, 2);
    Ok(())
}

#[tokio::test]
async fn successful_workspace_delete_removes_parent_and_all_versions() -> TestResult<()> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    let (status, created) = send(
        &router,
        Method::POST,
        "/api/stored/workspaces",
        Some(json!({"id":"successful-workspace-delete","name":"Delete me"})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{created}");
    let (status, updated) = send(
        &router,
        Method::PATCH,
        "/api/stored/workspaces/successful-workspace-delete",
        Some(json!({"name":"Updated"})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{updated}");
    let (status, deleted) = send(
        &router,
        Method::DELETE,
        "/api/stored/workspaces/successful-workspace-delete",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{deleted}");
    let parent_count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM scarlett_workspaces WHERE id='successful-workspace-delete'",
    )
    .fetch_one(&pool)
    .await?;
    let version_count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM scarlett_workspace_versions WHERE \"workspaceId\"='successful-workspace-delete'",
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!((parent_count, version_count), (0, 0));
    let (status, missing) = send(
        &router,
        Method::GET,
        "/api/stored/workspaces/successful-workspace-delete",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{missing}");
    Ok(())
}
