use super::*;

const OWN_PROJECT: &str = "0340e8400-e29b-41d4-a716-446655440001";
const FOREIGN_PROJECT: &str = "0340e8400-e29b-41d4-a716-446655440002";

async fn project_router(fx: &Fixture) -> TestResult<Router> {
    sqlx::query(
        "INSERT INTO projects (id,org_id,created_by,name,created_at,updated_at) VALUES \
         ($1::uuid,'local','local','Stored scope owner',now(),now()),\
         ($2::uuid,'foreign-org','foreign','Stored scope foreign',now(),now()) \
         ON CONFLICT (id) DO NOTHING",
    )
    .bind(OWN_PROJECT)
    .bind(FOREIGN_PROJECT)
    .execute(&fx.pool)
    .await?;
    Ok(integration_router(fx, &[]))
}

async fn send_project(
    router: &Router,
    method: Method,
    path: &str,
    project: Option<&str>,
    body: Option<Value>,
) -> TestResult<(StatusCode, Value)> {
    let mut builder = Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method(method)
        .uri(path)
        .header(header::HOST, "localhost")
        .header(header::ORIGIN, "http://localhost");
    if let Some(project) = project {
        builder = builder.header("x-scarlett-project", project);
    }
    let request = match body {
        Some(value) => builder
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(value.to_string()))?,
        None => builder.body(Body::empty())?,
    };
    let response = router.clone().oneshot(request).await?;
    let status = response.status();
    let bytes = to_bytes(response.into_body(), 16 * 1024 * 1024).await?;
    Ok((
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    ))
}

#[tokio::test]
async fn mounted_stored_scope_rejects_missing_malformed_unknown_and_foreign_projects() -> TestResult
{
    let fx = fixture().await?;
    let router = project_router(&fx).await?;
    for project in [None, Some("not-a-uuid"), Some("")] {
        let (status, body) = send_project(
            &router,
            Method::GET,
            "/api/stored/workspaces",
            project,
            None,
        )
        .await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert_eq!(body["error"], "Select a project with X-Scarlett-Project.");
    }
    for project in [uuid::Uuid::nil().to_string(), FOREIGN_PROJECT.to_owned()] {
        let (status, body) = send_project(
            &router,
            Method::GET,
            "/api/stored/workspaces",
            Some(&project),
            None,
        )
        .await?;
        assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
        assert_eq!(body["error"], "Project not found");
    }
    let duplicate = Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method(Method::GET)
        .uri("/api/stored/workspaces")
        .header(header::HOST, "localhost")
        .header(header::ORIGIN, "http://localhost")
        .header("x-scarlett-project", OWN_PROJECT)
        .header("x-scarlett-project", OWN_PROJECT)
        .body(Body::empty())?;
    let response = router.clone().oneshot(duplicate).await?;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let (status, body) = send_project(
        &router,
        Method::GET,
        "/api/stored/workspaces",
        Some(OWN_PROJECT),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["workspaces"], json!([]));
    Ok(())
}

#[tokio::test]
async fn mounted_stored_workspace_with_a_slash_in_its_id_is_addressed_encoded() -> TestResult {
    let fx = fixture().await?;
    let router = project_router(&fx).await?;
    let (status, created) = send_project(
        &router,
        Method::POST,
        "/api/stored/workspaces",
        Some(OWN_PROJECT),
        Some(json!({
            "id": "team/workspace",
            "name": "Team",
            "filesystem": {"provider": "local", "config": {}}
        })),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{created}");
    assert_eq!(created["id"], "team/workspace");

    let (status, read) = send_project(
        &router,
        Method::GET,
        "/api/stored/workspaces/team%2Fworkspace",
        Some(OWN_PROJECT),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{read}");
    assert_eq!(read["id"], "team/workspace");
    let (status, _) = send_project(
        &router,
        Method::GET,
        "/api/stored/workspaces/team/workspace",
        Some(OWN_PROJECT),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, missing) = send_project(
        &router,
        Method::GET,
        "/api/stored/workspaces/x%2Fy",
        Some(OWN_PROJECT),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{missing}");
    assert_eq!(missing["error"], "Stored workspace with id x/y not found");
    Ok(())
}

#[tokio::test]
async fn mounted_stored_workspace_traversal_id_is_only_an_encoded_database_key() -> TestResult {
    let fx = fixture().await?;
    let router = project_router(&fx).await?;
    let (status, created) = send_project(
        &router,
        Method::POST,
        "/api/stored/workspaces",
        Some(OWN_PROJECT),
        Some(json!({"id":"../../etc","name":"Traversal key"})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{created}");
    let (status, read) = send_project(
        &router,
        Method::GET,
        "/api/stored/workspaces/..%2F..%2Fetc",
        Some(OWN_PROJECT),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{read}");
    assert_eq!(read["id"], "../../etc");
    let (status, literal) = send_project(
        &router,
        Method::GET,
        "/api/stored/workspaces/../../etc",
        Some(OWN_PROJECT),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{literal}");
    Ok(())
}

#[tokio::test]
async fn mounted_stored_workspace_crud_paginates_and_deletes_only_requested_workspace() -> TestResult
{
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let target = json!({
        "id": "mounted-ws-delete-target",
        "name": "Mounted Workspace",
        "description": "Initial description",
        "metadata": {"team": "alpha"},
        "authorId": "forged-owner",
        "filesystem": {"provider": "local", "config": {"root": "."}},
        "sandbox": {"provider": "local", "config": {"workdir": "/tmp"}},
        "mounts": {},
        "search": {"searchIndexName": "mounted-index"},
        "skills": ["skill-one"],
        "tools": {"enabled": false},
        "autoSync": true,
        "operationTimeout": 45000
    });
    let (status, created) = send(
        &router,
        Method::POST,
        "/api/stored/workspaces",
        Some(target),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{created}");
    assert_eq!(created["id"], "mounted-ws-delete-target");
    assert_eq!(created["status"], "draft");
    assert_eq!(created["name"], "Mounted Workspace");
    assert_eq!(created["description"], "Initial description");
    assert_eq!(created["metadata"], json!({"team":"alpha"}));
    assert_eq!(created["authorId"], "local");
    assert_eq!(
        created["filesystem"],
        json!({"provider":"local","config":{"root":"."}})
    );
    assert_eq!(
        created["sandbox"],
        json!({"provider":"local","config":{"workdir":"/tmp"}})
    );
    assert_eq!(
        created["search"],
        json!({"searchIndexName":"mounted-index"})
    );
    assert_eq!(created["skills"], json!(["skill-one"]));
    assert_eq!(created["tools"], json!({"enabled":false}));
    assert_eq!(created["autoSync"], true);
    assert_eq!(created["operationTimeout"], 45000);
    let initial_version: String = sqlx::query_scalar(
        "SELECT id FROM scarlett_workspace_versions WHERE \"workspaceId\"=$1 ORDER BY \"versionNumber\" DESC LIMIT 1",
    )
    .bind("mounted-ws-delete-target")
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(created["resolvedVersionId"], initial_version);

    let stale_active_version = "11111111-1111-4111-8111-111111111111";
    sqlx::query("UPDATE scarlett_workspaces SET \"activeVersionId\"=$2 WHERE id=$1")
        .bind("mounted-ws-delete-target")
        .bind(stale_active_version)
        .execute(&fx.pool)
        .await?;
    let (status, stale_detail) = send(
        &router,
        Method::GET,
        "/api/stored/workspaces/mounted-ws-delete-target",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{stale_detail}");
    assert_eq!(stale_detail["activeVersionId"], stale_active_version);
    assert_eq!(stale_detail["resolvedVersionId"], initial_version);
    assert_eq!(stale_detail["filesystem"], created["filesystem"]);

    let (status, stale_list) = send(&router, Method::GET, "/api/stored/workspaces", None).await?;
    assert_eq!(status, StatusCode::OK, "{stale_list}");
    let stale_listed_workspace = stale_list["workspaces"]
        .as_array()
        .and_then(|workspaces| {
            workspaces
                .iter()
                .find(|workspace| workspace["id"] == "mounted-ws-delete-target")
        })
        .ok_or("workspace with stale active version missing from collection")?;
    assert_eq!(
        stale_listed_workspace["activeVersionId"],
        stale_active_version
    );
    assert_eq!(stale_listed_workspace["resolvedVersionId"], initial_version);
    assert_eq!(stale_listed_workspace["filesystem"], created["filesystem"]);
    sqlx::query("UPDATE scarlett_workspaces SET \"activeVersionId\"=NULL WHERE id=$1")
        .bind("mounted-ws-delete-target")
        .execute(&fx.pool)
        .await?;

    let (status, retained) = send(
        &router,
        Method::POST,
        "/api/stored/workspaces",
        Some(json!({"name":"Retained Workspace","filesystem":{"provider":"local","config":{}}})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{retained}");
    assert_eq!(retained["id"], "retained-workspace");
    assert_eq!(retained["name"], "Retained Workspace");

    let (status, first_page) = send(
        &router,
        Method::GET,
        "/api/stored/workspaces?page=0&perPage=1",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{first_page}");
    assert_eq!(first_page["total"], 2);
    assert_eq!(first_page["page"], 0);
    assert_eq!(first_page["perPage"], 1);
    assert_eq!(first_page["hasMore"], true);
    assert_eq!(first_page["workspaces"].as_array().map(Vec::len), Some(1));
    assert_eq!(first_page["workspaces"][0]["runtimeRegistered"], false);

    let (status, second_page) = send(
        &router,
        Method::GET,
        "/api/stored/workspaces?page=1&perPage=1",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{second_page}");
    assert_eq!(second_page["total"], 2);
    assert_eq!(second_page["page"], 1);
    assert_eq!(second_page["perPage"], 1);
    assert_eq!(second_page["hasMore"], false);
    assert_eq!(second_page["workspaces"].as_array().map(Vec::len), Some(1));
    let first_id = &first_page["workspaces"][0]["id"];
    let second_id = &second_page["workspaces"][0]["id"];
    assert_ne!(first_id, second_id);
    assert!(
        [first_id.as_str(), second_id.as_str()].contains(&Some("mounted-ws-delete-target"))
            && [first_id.as_str(), second_id.as_str()].contains(&Some("retained-workspace")),
        "{first_page} {second_page}"
    );
    for workspace in [&first_page["workspaces"][0], &second_page["workspaces"][0]] {
        let expected_version = if workspace["id"] == "mounted-ws-delete-target" {
            initial_version.as_str()
        } else {
            retained["resolvedVersionId"]
                .as_str()
                .ok_or("retained version missing")?
        };
        assert_eq!(workspace["resolvedVersionId"], expected_version);
    }

    let (status, detail) = send(
        &router,
        Method::GET,
        "/api/stored/workspaces/mounted-ws-delete-target",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{detail}");
    assert_eq!(detail["filesystem"], created["filesystem"]);
    assert_eq!(detail["metadata"], json!({"team":"alpha"}));
    assert_eq!(detail["resolvedVersionId"], initial_version);

    let (status, updated) = send(
        &router,
        Method::PATCH,
        "/api/stored/workspaces/mounted-ws-delete-target",
        Some(json!({"description":"Updated description","autoSync":false})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{updated}");
    assert_eq!(updated["description"], "Updated description");
    assert_eq!(updated["autoSync"], false);
    assert_eq!(updated["filesystem"], created["filesystem"]);
    let updated_version: String = sqlx::query_scalar(
        "SELECT id FROM scarlett_workspace_versions WHERE \"workspaceId\"=$1 ORDER BY \"versionNumber\" DESC LIMIT 1",
    )
    .bind("mounted-ws-delete-target")
    .fetch_one(&fx.pool)
    .await?;
    assert_ne!(updated_version, initial_version);
    assert_eq!(updated["resolvedVersionId"], updated_version);

    let (status, retained_detail) = send(
        &router,
        Method::GET,
        "/api/stored/workspaces/retained-workspace",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{retained_detail}");
    assert_eq!(retained_detail["name"], "Retained Workspace");
    let retained_version: String = sqlx::query_scalar(
        "SELECT id FROM scarlett_workspace_versions WHERE \"workspaceId\"=$1 ORDER BY \"versionNumber\" DESC LIMIT 1",
    )
    .bind("retained-workspace")
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(retained_detail["resolvedVersionId"], retained_version);

    let (status, deleted) = send(
        &router,
        Method::DELETE,
        "/api/stored/workspaces/mounted-ws-delete-target",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{deleted}");
    assert_eq!(
        deleted,
        json!({"success":true,"message":"Workspace mounted-ws-delete-target deleted successfully"})
    );
    let target_versions: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM scarlett_workspace_versions WHERE \"workspaceId\" = $1",
    )
    .bind("mounted-ws-delete-target")
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(target_versions, 0);
    let retained_versions: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM scarlett_workspace_versions WHERE \"workspaceId\" = $1",
    )
    .bind("retained-workspace")
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(retained_versions, 1);

    let (status, missing) = send(
        &router,
        Method::GET,
        "/api/stored/workspaces/mounted-ws-delete-target",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{missing}");
    assert_eq!(
        missing["error"],
        "Stored workspace with id mounted-ws-delete-target not found"
    );

    let (status, retained_after_delete) = send(
        &router,
        Method::GET,
        "/api/stored/workspaces/retained-workspace",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{retained_after_delete}");
    assert_eq!(retained_after_delete["id"], "retained-workspace");
    let retained_version_after_delete: String = sqlx::query_scalar(
        "SELECT id FROM scarlett_workspace_versions WHERE \"workspaceId\"=$1 ORDER BY \"versionNumber\" DESC LIMIT 1",
    )
    .bind("retained-workspace")
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(
        retained_after_delete["resolvedVersionId"],
        retained_version_after_delete
    );
    assert_eq!(retained_version_after_delete, retained_version);

    let (status, final_list) = send(&router, Method::GET, "/api/stored/workspaces", None).await?;
    assert_eq!(status, StatusCode::OK, "{final_list}");
    assert_eq!(final_list["total"], 1);
    assert_eq!(final_list["workspaces"].as_array().map(Vec::len), Some(1));
    assert_eq!(final_list["workspaces"][0]["id"], "retained-workspace");
    assert_eq!(final_list["workspaces"][0]["name"], "Retained Workspace");
    assert_eq!(
        final_list["workspaces"][0]["filesystem"],
        retained["filesystem"]
    );
    assert_eq!(
        final_list["workspaces"][0]["resolvedVersionId"],
        retained_version
    );
    assert_eq!(final_list["workspaces"][0]["runtimeRegistered"], false);
    Ok(())
}

#[tokio::test]
async fn mounted_stored_workspace_empty_id_uses_derived_id() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let (status, created) = send(
        &router,
        Method::POST,
        "/api/stored/workspaces",
        Some(json!({
            "id": "",
            "name": "Derived Workspace From Empty ID",
            "filesystem": {"provider": "local", "config": {}}
        })),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{created}");
    assert_eq!(created["id"], "derived-workspace-from-empty-id");
    assert!(created["resolvedVersionId"].as_str().is_some(), "{created}");

    let (status, detail) = send(
        &router,
        Method::GET,
        "/api/stored/workspaces/derived-workspace-from-empty-id",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{detail}");
    assert_eq!(detail["id"], created["id"]);
    assert_eq!(detail["resolvedVersionId"], created["resolvedVersionId"]);
    Ok(())
}

#[tokio::test]
async fn mounted_stored_workspace_lists_more_than_one_hundred_items() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    crate::units::contract::agent_api::stored_scope::test_support::scope_raw_inserts(&fx.pool)
        .await?;
    sqlx::query(
        "INSERT INTO scarlett_workspaces (id,status,\"authorId\",metadata,\"createdAt\",\"updatedAt\") SELECT 'mounted-ws-page-' || n,'draft','local','{}'::jsonb,now(),now() FROM generate_series(1,101) AS n",
    )
    .execute(&fx.pool)
    .await?;
    sqlx::query(
        "INSERT INTO scarlett_workspace_versions (id,\"workspaceId\",\"versionNumber\",name,filesystem,\"createdAt\") SELECT 'mounted-ws-page-version-' || n,'mounted-ws-page-' || n,1,'Paged Workspace','{\"provider\":\"local\",\"config\":{}}'::jsonb,now() FROM generate_series(1,101) AS n",
    )
    .execute(&fx.pool)
    .await?;

    let (status, listed) = send(
        &router,
        Method::GET,
        "/api/stored/workspaces?perPage=101",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{listed}");
    assert_eq!(listed["total"], 101);
    assert_eq!(listed["perPage"], 101);
    assert_eq!(listed["workspaces"].as_array().map(Vec::len), Some(101));
    Ok(())
}

#[tokio::test]
async fn mounted_stored_workspace_enforces_schema_without_invalid_mutation() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let (status, created) = send(
        &router,
        Method::POST,
        "/api/stored/workspaces",
        Some(json!({
            "id": "mounted-ws-schema-check",
            "name": "Schema Check",
            "filesystem": {"provider": "local", "config": {}}
        })),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{created}");
    let created_version: String = sqlx::query_scalar(
        "SELECT id FROM scarlett_workspace_versions WHERE \"workspaceId\"=$1 ORDER BY \"versionNumber\" DESC LIMIT 1",
    )
    .bind("mounted-ws-schema-check")
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(created["resolvedVersionId"], created_version);
    for field in [
        "sandbox",
        "mounts",
        "search",
        "skills",
        "tools",
        "autoSync",
        "operationTimeout",
    ] {
        assert!(
            created.get(field).is_none_or(|value| !value.is_null()),
            "{field} was null: {created}"
        );
    }

    for invalid_create in [
        json!({
            "id": "mounted-ws-invalid-provider",
            "name": "Invalid provider",
            "filesystem": {"provider": 4, "config": {}}
        }),
        json!({
            "id": "mounted-ws-invalid-extra",
            "name": "Invalid extra",
            "filesystem": {"provider": "local", "config": {}, "extra": true}
        }),
        json!({"id": "mounted-ws-invalid-metadata", "name": "Invalid metadata", "metadata": null}),
    ] {
        let (status, rejected) = send(
            &router,
            Method::POST,
            "/api/stored/workspaces",
            Some(invalid_create.clone()),
        )
        .await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{rejected}");
        let id = invalid_create["id"].as_str().ok_or("test workspace id")?;
        let (status, missing) = send(
            &router,
            Method::GET,
            &format!("/api/stored/workspaces/{id}"),
            None,
        )
        .await?;
        assert_eq!(status, StatusCode::NOT_FOUND, "{missing}");
        let versions: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM scarlett_workspace_versions WHERE \"workspaceId\"=$1",
        )
        .bind(id)
        .fetch_one(&fx.pool)
        .await?;
        assert_eq!(versions, 0, "invalid create wrote a version for {id}");
    }

    let original_version: Value = sqlx::query_scalar(
        "SELECT to_jsonb(v) FROM scarlett_workspace_versions v WHERE v.\"workspaceId\"=$1",
    )
    .bind("mounted-ws-schema-check")
    .fetch_one(&fx.pool)
    .await?;

    for invalid_patch in [
        json!({"filesystem": {"provider": "local", "config": {}, "extra": true}}),
        json!({"autoSync": "yes"}),
        json!({"metadata": null}),
    ] {
        let (status, rejected) = send(
            &router,
            Method::PATCH,
            "/api/stored/workspaces/mounted-ws-schema-check",
            Some(invalid_patch),
        )
        .await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{rejected}");
    }
    let versions: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM scarlett_workspace_versions WHERE \"workspaceId\"=$1",
    )
    .bind("mounted-ws-schema-check")
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(versions, 1);
    let persisted_versions: Vec<Value> = sqlx::query_scalar(
        "SELECT to_jsonb(v) FROM scarlett_workspace_versions v WHERE v.\"workspaceId\"=$1 ORDER BY v.\"versionNumber\"",
    )
    .bind("mounted-ws-schema-check")
    .fetch_all(&fx.pool)
    .await?;
    assert_eq!(persisted_versions, vec![original_version]);
    let (status, unchanged) = send(
        &router,
        Method::GET,
        "/api/stored/workspaces/mounted-ws-schema-check",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{unchanged}");
    assert_eq!(unchanged["activeVersionId"], Value::Null);
    assert_eq!(unchanged["authorId"], "local");
    assert_eq!(unchanged["description"], Value::Null);
    assert_eq!(unchanged["resolvedVersionId"], created["resolvedVersionId"]);
    assert_eq!(
        unchanged["filesystem"],
        json!({"provider":"local","config":{}})
    );
    let mut unchanged_keys = unchanged
        .as_object()
        .ok_or("workspace response is not an object")?
        .keys()
        .cloned()
        .collect::<Vec<_>>();
    unchanged_keys.sort();
    assert_eq!(
        unchanged_keys,
        [
            "activeVersionId",
            "authorId",
            "autoSync",
            "createdAt",
            "description",
            "filesystem",
            "id",
            "name",
            "resolvedVersionId",
            "status",
            "updatedAt",
        ]
    );
    assert!(unchanged.get("metadata").is_none());

    let mut previous_version = created_version;
    for (timeout, expected_count) in [(json!(1.25), 2), (json!(2147483648_i64), 3)] {
        let (status, patched) = send(
            &router,
            Method::PATCH,
            "/api/stored/workspaces/mounted-ws-schema-check",
            Some(json!({"operationTimeout": timeout})),
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{patched}");
        assert_eq!(patched["operationTimeout"], timeout);
        let selected_version: String = sqlx::query_scalar(
            "SELECT id FROM scarlett_workspace_versions WHERE \"workspaceId\"=$1 ORDER BY \"versionNumber\" DESC LIMIT 1",
        )
        .bind("mounted-ws-schema-check")
        .fetch_one(&fx.pool)
        .await?;
        assert_ne!(selected_version, previous_version);
        assert_eq!(patched["resolvedVersionId"], selected_version);
        previous_version = selected_version;

        let (status, listed) = send(&router, Method::GET, "/api/stored/workspaces", None).await?;
        assert_eq!(status, StatusCode::OK, "{listed}");
        let listed_workspace = listed["workspaces"]
            .as_array()
            .and_then(|workspaces| {
                workspaces
                    .iter()
                    .find(|workspace| workspace["id"] == "mounted-ws-schema-check")
            })
            .ok_or("workspace missing from collection")?;
        assert_eq!(listed_workspace["operationTimeout"], timeout);

        let (status, detail) = send(
            &router,
            Method::GET,
            "/api/stored/workspaces/mounted-ws-schema-check",
            None,
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{detail}");
        assert_eq!(detail["operationTimeout"], timeout);
        assert_eq!(detail["resolvedVersionId"], previous_version);
        assert_eq!(
            listed_workspace["resolvedVersionId"],
            detail["resolvedVersionId"]
        );
        let versions: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM scarlett_workspace_versions WHERE \"workspaceId\"=$1",
        )
        .bind("mounted-ws-schema-check")
        .fetch_one(&fx.pool)
        .await?;
        assert_eq!(versions, expected_count);
    }
    Ok(())
}

#[tokio::test]
async fn mounted_stored_workspace_rejects_persisted_invalid_config_until_repaired() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let id = "mounted-ws-invalid-persisted-config";
    let version_id = "mounted-ws-invalid-persisted-config-v1";
    let timestamp = "2024-02-03T04:05:06.123456Z";

    crate::units::contract::agent_api::stored_scope::test_support::scope_raw_inserts(&fx.pool)
        .await?;
    sqlx::query(
        "INSERT INTO scarlett_workspaces (id,status,\"authorId\",metadata,\"createdAt\",\"updatedAt\") VALUES ($1,'draft','local',$2,$3::timestamp,$3::timestamp)",
    )
    .bind(id)
    .bind(json!({}))
    .bind(timestamp)
    .execute(&fx.pool)
    .await?;
    sqlx::query(
        "INSERT INTO scarlett_workspace_versions (id,\"workspaceId\",\"versionNumber\",name,filesystem,\"createdAt\") VALUES ($1,$2,1,'Invalid persisted workspace',$3,$4::timestamp)",
    )
    .bind(version_id)
    .bind(id)
    .bind(json!({"provider": 4, "config": {}}))
    .bind(timestamp)
    .execute(&fx.pool)
    .await?;
    let original_version: Value =
        sqlx::query_scalar("SELECT to_jsonb(v) FROM scarlett_workspace_versions v WHERE id=$1")
            .bind(version_id)
            .fetch_one(&fx.pool)
            .await?;

    let (status, rejected_list) =
        send(&router, Method::GET, "/api/stored/workspaces", None).await?;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{rejected_list}");
    let (status, rejected_detail) = send(
        &router,
        Method::GET,
        &format!("/api/stored/workspaces/{id}"),
        None,
    )
    .await?;
    assert_eq!(
        status,
        StatusCode::INTERNAL_SERVER_ERROR,
        "{rejected_detail}"
    );

    let (status, repaired) = send(
        &router,
        Method::PATCH,
        &format!("/api/stored/workspaces/{id}"),
        Some(json!({"filesystem":{"provider":"local","config":{}}})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{repaired}");
    assert_eq!(repaired["activeVersionId"], Value::Null);
    assert_eq!(repaired["authorId"], "local");
    assert_eq!(repaired["description"], Value::Null);
    let mut repaired_keys = repaired
        .as_object()
        .ok_or("repaired workspace response is not an object")?
        .keys()
        .cloned()
        .collect::<Vec<_>>();
    repaired_keys.sort();
    assert_eq!(
        repaired_keys,
        [
            "activeVersionId",
            "authorId",
            "autoSync",
            "createdAt",
            "description",
            "filesystem",
            "id",
            "metadata",
            "name",
            "resolvedVersionId",
            "status",
            "updatedAt",
        ]
    );
    assert_eq!(repaired["createdAt"], timestamp);
    let repaired_updated_at = repaired["updatedAt"]
        .as_str()
        .ok_or("repaired updatedAt missing")?;
    assert!(chrono::DateTime::parse_from_rfc3339(repaired_updated_at).is_ok());

    let (status, listed) = send(&router, Method::GET, "/api/stored/workspaces", None).await?;
    assert_eq!(status, StatusCode::OK, "{listed}");
    let listed_workspace = listed["workspaces"]
        .as_array()
        .and_then(|workspaces| workspaces.iter().find(|workspace| workspace["id"] == id))
        .ok_or("repaired workspace missing from collection")?;
    assert_eq!(
        listed_workspace["resolvedVersionId"],
        repaired["resolvedVersionId"]
    );
    assert_eq!(listed_workspace["createdAt"], timestamp);
    assert_eq!(listed_workspace["updatedAt"], repaired["updatedAt"]);

    let (status, detail) = send(
        &router,
        Method::GET,
        &format!("/api/stored/workspaces/{id}"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{detail}");
    assert_eq!(detail["resolvedVersionId"], repaired["resolvedVersionId"]);
    assert_eq!(detail["createdAt"], timestamp);
    assert_eq!(detail["updatedAt"], repaired["updatedAt"]);
    let persisted_versions: Vec<Value> = sqlx::query_scalar(
        "SELECT to_jsonb(v) FROM scarlett_workspace_versions v WHERE v.\"workspaceId\"=$1 ORDER BY v.\"versionNumber\"",
    )
    .bind(id)
    .fetch_all(&fx.pool)
    .await?;
    assert_eq!(persisted_versions.len(), 2);
    assert_eq!(persisted_versions[0], original_version);
    assert_eq!(repaired["resolvedVersionId"], persisted_versions[1]["id"]);
    assert_eq!(persisted_versions[1]["versionNumber"], 2);
    assert_eq!(
        persisted_versions[1]["filesystem"],
        json!({"provider":"local","config":{}})
    );
    assert_ne!(persisted_versions[1]["id"], version_id);
    Ok(())
}
