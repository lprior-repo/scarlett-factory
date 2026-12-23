use super::*;

async fn listed_mcp_version_id(
    router: &Router,
    client_id: &str,
    version_number: i64,
) -> TestResult<String> {
    let (status, listed) = send(
        router,
        Method::GET,
        &format!("/api/stored/mcp-clients/{client_id}/versions"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{listed}");
    let version_id = listed["versions"]
        .as_array()
        .and_then(|versions| {
            versions
                .iter()
                .find(|version| version["versionNumber"] == version_number)
        })
        .and_then(|version| version["id"].as_str())
        .ok_or_else(|| format!("MCP version {version_number} is missing for {client_id}"))?;
    Ok(version_id.to_owned())
}

#[tokio::test]
async fn stored_mcp_clients_create_list_resolve_update_and_delete() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let id = "mounted-oracle-mcp";

    let (status, created) = send(
        &router,
        Method::POST,
        "/api/stored/mcp-clients",
        Some(json!({
            "id": id,
            "name": "Mounted Oracle MCP",
            "description": "Initial mounted configuration",
            "servers": {
                "local": {"type": "http", "url": "http://127.0.0.1:9999", "timeout": 2500}
            },
            "authorId": "mounted-author",
            "metadata": {"origin": "mounted-contract"}
        })),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{created}");
    assert_eq!(created["id"], id);
    assert_eq!(created["status"], "draft");
    assert!(created.get("resolvedVersionId").is_none());
    assert!(created.get("activeVersionId").is_none());
    assert!(created["createdAt"].as_str().is_some());
    assert!(created["updatedAt"].as_str().is_some());
    assert!(created.get("createdAtZ").is_none());
    assert!(created.get("updatedAtZ").is_none());
    assert_eq!(created["name"], "Mounted Oracle MCP");
    assert_eq!(created["servers"]["local"]["url"], "http://127.0.0.1:9999");
    assert_eq!(created["authorId"], "mounted-author");
    assert_eq!(created["metadata"]["origin"], "mounted-contract");

    let (status, published) = send(&router, Method::GET, "/api/stored/mcp-clients", None).await?;
    assert_eq!(status, StatusCode::OK, "{published}");
    assert_eq!(published["mcpClients"], json!([]));
    assert_eq!(published["total"], 0);

    let (status, drafts) = send(
        &router,
        Method::GET,
        "/api/stored/mcp-clients?status=draft",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{drafts}");
    assert_eq!(drafts["total"], 1);
    assert_eq!(drafts["mcpClients"][0]["id"], id);
    assert!(drafts["mcpClients"][0].get("resolvedVersionId").is_none());
    assert!(drafts["mcpClients"][0].get("activeVersionId").is_none());
    assert_eq!(drafts["mcpClients"][0]["name"], "Mounted Oracle MCP");

    let (status, detail) = send(
        &router,
        Method::GET,
        "/api/stored/mcp-clients/mounted-oracle-mcp?status=draft",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{detail}");
    assert_eq!(detail["servers"]["local"]["timeout"], 2500);
    assert!(detail.get("resolvedVersionId").is_none());
    assert!(detail.get("activeVersionId").is_none());
    let initial_version_id = listed_mcp_version_id(&router, id, 1).await?;
    let (status, initial_version) = send(
        &router,
        Method::GET,
        &format!("/api/stored/mcp-clients/{id}/versions/{initial_version_id}"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{initial_version}");
    assert_eq!(initial_version["name"], detail["name"]);
    assert_eq!(initial_version["description"], detail["description"]);
    assert_eq!(initial_version["servers"], detail["servers"]);

    let (status, updated) = send(
        &router,
        Method::PATCH,
        "/api/stored/mcp-clients/mounted-oracle-mcp",
        Some(json!({
            "description": "Updated mounted configuration",
            "servers": {
                "local": {"type": "http", "url": "http://127.0.0.1:9998"}
            },
            "metadata": {"origin": "mounted-contract", "revision": 2}
        })),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{updated}");
    assert_eq!(updated["name"], "Mounted Oracle MCP");
    assert!(updated.get("resolvedVersionId").is_none());
    assert!(updated.get("activeVersionId").is_none());
    assert!(updated["createdAt"].as_str().is_some());
    assert!(updated["updatedAt"].as_str().is_some());
    assert!(updated.get("createdAtZ").is_none());
    assert!(updated.get("updatedAtZ").is_none());
    assert_eq!(updated["description"], "Updated mounted configuration");
    assert_eq!(updated["servers"]["local"]["url"], "http://127.0.0.1:9998");
    assert_eq!(updated["authorId"], "mounted-author");
    assert_eq!(updated["metadata"]["revision"], 2);
    let updated_version_id = listed_mcp_version_id(&router, id, 2).await?;
    let (status, updated_version) = send(
        &router,
        Method::GET,
        &format!("/api/stored/mcp-clients/{id}/versions/{updated_version_id}"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{updated_version}");
    assert_eq!(updated_version["name"], updated["name"]);
    assert_eq!(updated_version["description"], updated["description"]);
    assert_eq!(updated_version["servers"], updated["servers"]);

    let (status, after_update) = send(
        &router,
        Method::GET,
        "/api/stored/mcp-clients/mounted-oracle-mcp?status=draft",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{after_update}");
    assert_eq!(after_update["description"], "Updated mounted configuration");
    assert_eq!(
        after_update["servers"]["local"]["url"],
        "http://127.0.0.1:9998"
    );
    assert_eq!(after_update["name"], updated_version["name"]);
    assert_eq!(after_update["description"], updated_version["description"]);
    assert_eq!(after_update["servers"], updated_version["servers"]);

    let (status, deleted) = send(
        &router,
        Method::DELETE,
        "/api/stored/mcp-clients/mounted-oracle-mcp",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{deleted}");
    assert_eq!(deleted["success"], true);
    assert_eq!(
        deleted["message"],
        "MCP client mounted-oracle-mcp deleted successfully"
    );

    let (status, missing) = send(
        &router,
        Method::GET,
        "/api/stored/mcp-clients/mounted-oracle-mcp",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{missing}");
    assert_eq!(
        missing["error"],
        "Stored MCP client with id mounted-oracle-mcp not found"
    );
    Ok(())
}

#[tokio::test]
async fn stored_mcp_client_delete_atomically_removes_only_owned_versions() -> TestResult<()> {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let create_client = |id: &str, owner: &str| {
        json!({
            "id": id,
            "name": id,
            "servers": {"local": {"type": "stdio", "command": id}},
            "authorId": owner
        })
    };
    let (status, owned) = send(
        &router,
        Method::POST,
        "/api/stored/mcp-clients",
        Some(create_client("mcp-delete-owned", "tenant-a")),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{owned}");
    let owned_version = listed_mcp_version_id(&router, "mcp-delete-owned", 1).await?;
    let (status, other) = send(
        &router,
        Method::POST,
        "/api/stored/mcp-clients",
        Some(create_client("mcp-delete-other", "tenant-b")),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{other}");
    let other_version = listed_mcp_version_id(&router, "mcp-delete-other", 1).await?;

    let (status, deleted) = send(
        &router,
        Method::DELETE,
        "/api/stored/mcp-clients/mcp-delete-owned",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{deleted}");
    assert_eq!(deleted["success"], true);
    let parent_exists: bool =
        sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM scarlett_mcp_clients WHERE id=$1)")
            .bind("mcp-delete-owned")
            .fetch_one(&fx.pool)
            .await?;
    let owned_versions: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM scarlett_mcp_client_versions WHERE \"mcpClientId\"=$1",
    )
    .bind("mcp-delete-owned")
    .fetch_one(&fx.pool)
    .await?;
    assert!(!parent_exists);
    assert_eq!(owned_versions, 0);
    let owned_version_exists: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM scarlett_mcp_client_versions WHERE id=$1 AND \"mcpClientId\"=$2)",
    )
    .bind(&owned_version)
    .bind("mcp-delete-owned")
    .fetch_one(&fx.pool)
    .await?;
    assert!(!owned_version_exists);

    let (status, retained) = send(
        &router,
        Method::GET,
        &format!("/api/stored/mcp-clients/mcp-delete-other/versions/{other_version}"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{retained}");
    assert_eq!(retained["mcpClientId"], "mcp-delete-other");
    assert_eq!(retained["id"], other_version);
    let (status, repeated) = send(
        &router,
        Method::DELETE,
        "/api/stored/mcp-clients/mcp-delete-owned",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{repeated}");
    assert_eq!(
        repeated["error"],
        "Stored MCP client with id mcp-delete-owned not found"
    );

    sqlx::query(
        "INSERT INTO scarlett_mcp_client_versions (id, \"mcpClientId\", \"versionNumber\", name, servers, \"createdAt\") VALUES ($1, $2, 1, 'orphan', '{}'::jsonb, now())",
    )
    .bind("mcp-delete-missing-version")
    .bind("mcp-delete-missing")
    .execute(&fx.pool)
    .await?;
    let (status, missing) = send(
        &router,
        Method::DELETE,
        "/api/stored/mcp-clients/mcp-delete-missing",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{missing}");
    let orphan_remains: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM scarlett_mcp_client_versions WHERE id=$1 AND \"mcpClientId\"=$2)",
    )
    .bind("mcp-delete-missing-version")
    .bind("mcp-delete-missing")
    .fetch_one(&fx.pool)
    .await?;
    assert!(orphan_remains);

    let (status, failing) = send(
        &router,
        Method::POST,
        "/api/stored/mcp-clients",
        Some(create_client("mcp-delete-fail", "tenant-c")),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{failing}");
    sqlx::query(
        "CREATE FUNCTION reject_mcp_parent_delete() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN IF OLD.id = 'mcp-delete-fail' THEN RAISE EXCEPTION 'injected parent delete failure'; END IF; RETURN OLD; END; $$",
    )
    .execute(&fx.pool)
    .await?;
    sqlx::query(
        "CREATE TRIGGER reject_mcp_parent_delete BEFORE DELETE ON scarlett_mcp_clients FOR EACH ROW EXECUTE FUNCTION reject_mcp_parent_delete()",
    )
    .execute(&fx.pool)
    .await?;
    let (status, failure) = send(
        &router,
        Method::DELETE,
        "/api/stored/mcp-clients/mcp-delete-fail",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{failure}");
    let retained_after_failure: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM scarlett_mcp_client_versions WHERE \"mcpClientId\"=$1",
    )
    .bind("mcp-delete-fail")
    .fetch_one(&fx.pool)
    .await?;
    let parent_after_failure: bool =
        sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM scarlett_mcp_clients WHERE id=$1)")
            .bind("mcp-delete-fail")
            .fetch_one(&fx.pool)
            .await?;
    assert_eq!(retained_after_failure, 1);
    assert!(parent_after_failure);
    sqlx::query("DROP TRIGGER reject_mcp_parent_delete ON scarlett_mcp_clients")
        .execute(&fx.pool)
        .await?;
    sqlx::query("DROP FUNCTION reject_mcp_parent_delete()")
        .execute(&fx.pool)
        .await?;
    Ok(())
}

#[tokio::test]
async fn inactive_draft_mcp_version_can_be_deleted_without_active_pointer() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let base = "/api/stored/mcp-clients/mcp-delete-inactive";
    let (status, created) = send(
        &router,
        Method::POST,
        "/api/stored/mcp-clients",
        Some(json!({
            "id": "mcp-delete-inactive",
            "name": "Draft config",
            "servers": {"local": {"type": "stdio", "command": "draft"}}
        })),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{created}");
    let version_id = listed_mcp_version_id(&router, "mcp-delete-inactive", 1).await?;
    assert!(created.get("activeVersionId").is_none());

    let (status, deleted) = send(
        &router,
        Method::DELETE,
        &format!("{base}/versions/{version_id}"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{deleted}");
    let remaining: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM scarlett_mcp_client_versions WHERE \"mcpClientId\"=$1",
    )
    .bind("mcp-delete-inactive")
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(remaining, 0);
    Ok(())
}

#[tokio::test]
async fn concurrent_mcp_parent_delete_and_version_delete_return_missing_parent() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let (status, created) = send(
        &router,
        Method::POST,
        "/api/stored/mcp-clients",
        Some(json!({
            "id": "mcp-version-delete-parent-race",
            "name": "Initial",
            "servers": {"local": {"type": "stdio", "command": "initial"}}
        })),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{created}");
    let version_id = listed_mcp_version_id(&router, "mcp-version-delete-parent-race", 1).await?;

    const ADVISORY_KEY: i64 = 781_231_905;
    sqlx::query("CREATE FUNCTION gate_mcp_parent_version_delete() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN IF OLD.\"mcpClientId\" = 'mcp-version-delete-parent-race' THEN PERFORM pg_advisory_xact_lock(781231905); END IF; RETURN OLD; END; $$")
        .execute(&fx.pool)
        .await?;
    sqlx::query("CREATE TRIGGER gate_mcp_parent_version_delete BEFORE DELETE ON scarlett_mcp_client_versions FOR EACH ROW EXECUTE FUNCTION gate_mcp_parent_version_delete()")
        .execute(&fx.pool)
        .await?;
    let mut gate = fx.pool.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock($1)")
        .bind(ADVISORY_KEY)
        .execute(&mut *gate)
        .await?;

    let delete_parent_router = router.clone();
    let delete_parent = tokio::spawn(async move {
        send(
            &delete_parent_router,
            Method::DELETE,
            "/api/stored/mcp-clients/mcp-version-delete-parent-race",
            None,
        )
        .await
        .map_err(|error| std::io::Error::other(error.to_string()))
    });
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            let waiting: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT 1 FROM pg_locks l JOIN pg_stat_activity a ON l.pid=a.pid WHERE l.locktype='advisory' AND NOT l.granted AND a.query LIKE '%DELETE FROM scarlett_mcp_client_versions%')",
            )
            .fetch_one(&fx.pool)
            .await?;
            if waiting {
                break Ok::<(), sqlx::Error>(());
            }
            tokio::task::yield_now().await;
        }
    })
    .await??;

    let delete_version_router = router.clone();
    let delete_version = tokio::spawn(async move {
        send(
            &delete_version_router,
            Method::DELETE,
            &format!(
                "/api/stored/mcp-clients/mcp-version-delete-parent-race/versions/{version_id}"
            ),
            None,
        )
        .await
        .map_err(|error| std::io::Error::other(error.to_string()))
    });
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            let waiting: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT 1 FROM pg_stat_activity WHERE wait_event_type='Lock' AND query LIKE '%SELECT id FROM scarlett_mcp_clients%FOR UPDATE%')",
            )
            .fetch_one(&fx.pool)
            .await?;
            if waiting {
                break Ok::<(), sqlx::Error>(());
            }
            tokio::task::yield_now().await;
        }
    })
    .await??;

    gate.commit().await?;
    let (parent_status, parent_body) = delete_parent.await??;
    assert_eq!(parent_status, StatusCode::OK, "{parent_body}");
    let (version_status, version_body) = delete_version.await??;
    assert_eq!(version_status, StatusCode::NOT_FOUND, "{version_body}");
    assert_eq!(
        version_body["error"],
        "Stored MCP client with id mcp-version-delete-parent-race not found"
    );
    let parent_exists: bool =
        sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM scarlett_mcp_clients WHERE id=$1)")
            .bind("mcp-version-delete-parent-race")
            .fetch_one(&fx.pool)
            .await?;
    let remaining_versions: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM scarlett_mcp_client_versions WHERE \"mcpClientId\"=$1",
    )
    .bind("mcp-version-delete-parent-race")
    .fetch_one(&fx.pool)
    .await?;
    assert!(!parent_exists);
    assert_eq!(remaining_versions, 0);

    sqlx::query("DROP TRIGGER gate_mcp_parent_version_delete ON scarlett_mcp_client_versions")
        .execute(&fx.pool)
        .await?;
    sqlx::query("DROP FUNCTION gate_mcp_parent_version_delete()")
        .execute(&fx.pool)
        .await?;
    Ok(())
}

#[tokio::test]
async fn concurrent_mcp_version_create_and_delete_leave_no_orphan_rows() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let (status, created) = send(
        &router,
        Method::POST,
        "/api/stored/mcp-clients",
        Some(json!({
            "id": "mcp-concurrent-delete",
            "name": "Initial",
            "servers": {"local": {"type": "stdio", "command": "initial"}}
        })),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{created}");

    const ADVISORY_KEY: i64 = 781_231_904;
    sqlx::query("CREATE FUNCTION gate_mcp_version_delete() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN IF OLD.\"mcpClientId\" = 'mcp-concurrent-delete' THEN PERFORM pg_advisory_xact_lock(781231904); END IF; RETURN OLD; END; $$")
        .execute(&fx.pool)
        .await?;
    sqlx::query("CREATE TRIGGER gate_mcp_version_delete BEFORE DELETE ON scarlett_mcp_client_versions FOR EACH ROW EXECUTE FUNCTION gate_mcp_version_delete()")
        .execute(&fx.pool)
        .await?;
    let mut gate = fx.pool.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock($1)")
        .bind(ADVISORY_KEY)
        .execute(&mut *gate)
        .await?;

    let delete_router = router.clone();
    let delete = tokio::spawn(async move {
        send(
            &delete_router,
            Method::DELETE,
            "/api/stored/mcp-clients/mcp-concurrent-delete",
            None,
        )
        .await
        .map_err(|error| std::io::Error::other(error.to_string()))
    });
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            let waiting: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT 1 FROM pg_stat_activity a JOIN pg_locks l ON l.pid=a.pid WHERE l.locktype='advisory' AND NOT l.granted AND a.query LIKE '%DELETE FROM scarlett_mcp_client_versions%')",
            )
            .fetch_one(&fx.pool)
            .await?;
            if waiting {
                break Ok::<(), sqlx::Error>(());
            }
            tokio::task::yield_now().await;
        }
    })
    .await??;

    let create_router = router.clone();
    let create = tokio::spawn(async move {
        send(
            &create_router,
            Method::POST,
            "/api/stored/mcp-clients/mcp-concurrent-delete/versions",
            Some(json!({"changeMessage":"concurrent create"})),
        )
        .await
        .map_err(|error| std::io::Error::other(error.to_string()))
    });
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            let waiting: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT 1 FROM pg_stat_activity WHERE wait_event_type='Lock' AND query LIKE '%SELECT id FROM scarlett_mcp_clients%FOR UPDATE%')",
            )
            .fetch_one(&fx.pool)
            .await?;
            if waiting {
                break Ok::<(), sqlx::Error>(());
            }
            tokio::task::yield_now().await;
        }
    })
    .await??;

    gate.commit().await?;
    let (delete_status, delete_body) = delete.await??;
    assert_eq!(delete_status, StatusCode::OK, "{delete_body}");
    let (create_status, create_body) = create.await??;
    assert_eq!(create_status, StatusCode::NOT_FOUND, "{create_body}");
    assert_eq!(
        create_body["error"],
        "Stored MCP client with id mcp-concurrent-delete not found"
    );

    let parent_exists: bool =
        sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM scarlett_mcp_clients WHERE id=$1)")
            .bind("mcp-concurrent-delete")
            .fetch_one(&fx.pool)
            .await?;
    let versions_remain: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM scarlett_mcp_client_versions WHERE \"mcpClientId\"=$1",
    )
    .bind("mcp-concurrent-delete")
    .fetch_one(&fx.pool)
    .await?;
    assert!(!parent_exists);
    assert_eq!(versions_remain, 0);
    sqlx::query("DROP TRIGGER gate_mcp_version_delete ON scarlett_mcp_client_versions")
        .execute(&fx.pool)
        .await?;
    sqlx::query("DROP FUNCTION gate_mcp_version_delete()")
        .execute(&fx.pool)
        .await?;
    Ok(())
}

#[tokio::test]
async fn concurrent_mcp_version_activate_and_delete_never_leave_a_dangling_active_id() -> TestResult
{
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let base = "/api/stored/mcp-clients/mcp-concurrent-active";
    let (status, created) = send(
        &router,
        Method::POST,
        "/api/stored/mcp-clients",
        Some(json!({
            "id": "mcp-concurrent-active",
            "name": "Initial",
            "servers": {"local": {"type": "stdio", "command": "initial"}}
        })),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{created}");
    let (status, added) = send(
        &router,
        Method::POST,
        &format!("{base}/versions"),
        Some(json!({"changeMessage":"second version"})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{added}");
    let version_id = added["id"].as_str().ok_or("missing version id")?.to_owned();

    let barrier = std::sync::Arc::new(tokio::sync::Barrier::new(3));
    let activate_barrier = barrier.clone();
    let activate = async {
        activate_barrier.wait().await;
        send(
            &router,
            Method::POST,
            &format!("{base}/versions/{version_id}/activate"),
            None,
        )
        .await
    };
    let delete_barrier = barrier.clone();
    let delete = async {
        delete_barrier.wait().await;
        send(
            &router,
            Method::DELETE,
            &format!("{base}/versions/{version_id}"),
            None,
        )
        .await
    };
    let (activate_result, delete_result, _) =
        tokio::join!(activate, delete, async { barrier.wait().await });
    let (activate_status, activate_body) = activate_result?;
    let (delete_status, delete_body) = delete_result?;
    assert!(
        matches!(activate_status, StatusCode::OK | StatusCode::NOT_FOUND),
        "{activate_status}: {activate_body}"
    );
    assert!(
        matches!(
            delete_status,
            StatusCode::OK | StatusCode::BAD_REQUEST | StatusCode::NOT_FOUND
        ),
        "{delete_status}: {delete_body}"
    );
    let dangling_active_versions: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM scarlett_mcp_clients c WHERE c.id=$1 AND c.\"activeVersionId\" IS NOT NULL AND NOT EXISTS (SELECT 1 FROM scarlett_mcp_client_versions v WHERE v.id=c.\"activeVersionId\" AND v.\"mcpClientId\"=c.id)",
    )
    .bind("mcp-concurrent-active")
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(dangling_active_versions, 0);
    Ok(())
}

#[tokio::test]
async fn stored_mcp_clients_reject_duplicates_and_filter_list_by_author() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    for (id, name, author_id) in [
        ("mcp-list-owned", "Owned MCP", "owner-a"),
        ("mcp-list-other", "Other MCP", "owner-b"),
    ] {
        let (status, body) = send(
            &router,
            Method::POST,
            "/api/stored/mcp-clients",
            Some(json!({
                "id": id,
                "name": name,
                "servers": {"local": {"type": "stdio", "command": "local-mcp"}},
                "authorId": author_id
            })),
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{body}");
    }

    let (status, filtered) = send(
        &router,
        Method::GET,
        "/api/stored/mcp-clients?status=draft&authorId=owner-a",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{filtered}");
    assert_eq!(filtered["total"], 1);
    assert_eq!(filtered["mcpClients"].as_array().map(Vec::len), Some(1));
    assert_eq!(filtered["mcpClients"][0]["id"], "mcp-list-owned");
    let (status, no_matches) = send(
        &router,
        Method::GET,
        "/api/stored/mcp-clients?status=draft&authorId=unknown-owner",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{no_matches}");
    assert_eq!(no_matches["total"], 0, "{no_matches}");
    assert_eq!(no_matches["mcpClients"], json!([]));

    let (status, explicitly_empty) = send(
        &router,
        Method::GET,
        "/api/stored/mcp-clients?status=draft&authorId=",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{explicitly_empty}");
    assert_eq!(explicitly_empty["total"], 0, "{explicitly_empty}");
    assert_eq!(explicitly_empty["mcpClients"], json!([]));

    let (status, duplicate) = send(
        &router,
        Method::POST,
        "/api/stored/mcp-clients",
        Some(json!({
            "id": "mcp-list-owned",
            "name": "Replacement MCP",
            "servers": {"local": {"type": "stdio", "command": "replacement"}}
        })),
    )
    .await?;
    assert_eq!(status, StatusCode::CONFLICT, "{duplicate}");

    let (status, retained) = send(
        &router,
        Method::GET,
        "/api/stored/mcp-clients/mcp-list-owned?status=draft",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{retained}");
    assert_eq!(retained["name"], "Owned MCP");
    assert_eq!(retained["servers"]["local"]["command"], "local-mcp");
    Ok(())
}
