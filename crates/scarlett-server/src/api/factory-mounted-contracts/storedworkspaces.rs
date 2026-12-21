use super::*;

#[tokio::test]
async fn mounted_stored_workspace_rejects_unaddressable_slash_ids() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let (status, rejected) = send(
        &router,
        Method::POST,
        "/api/stored/workspaces",
        Some(json!({
            "id": "team/workspace",
            "name": "Team",
            "filesystem": {"provider": "local", "config": {}}
        })),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{rejected}");
    assert_eq!(rejected["error"], "Workspace ID must not contain '/'");

    let (status, listed) = send(&router, Method::GET, "/api/stored/workspaces", None).await?;
    assert_eq!(status, StatusCode::OK, "{listed}");
    assert_eq!(listed["total"], 0);
    assert_eq!(listed["workspaces"].as_array().map(Vec::len), Some(0));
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
    assert!(created["resolvedVersionId"].is_string(), "{created}");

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
    let initial_version = detail["resolvedVersionId"].clone();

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
    assert_ne!(updated["resolvedVersionId"], initial_version);

    let (status, retained_detail) = send(
        &router,
        Method::GET,
        "/api/stored/workspaces/retained-workspace",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{retained_detail}");
    assert_eq!(retained_detail["name"], "Retained Workspace");
    let retained_version = retained_detail["resolvedVersionId"].clone();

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
    assert_eq!(retained_after_delete["resolvedVersionId"], retained_version);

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
    assert_eq!(final_list["workspaces"][0]["runtimeRegistered"], false);
    Ok(())
}
