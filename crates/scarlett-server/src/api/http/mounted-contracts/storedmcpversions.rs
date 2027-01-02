use super::*;

#[tokio::test]
async fn mounted_stored_mcp_versions_compare_activate_and_delete() -> TestResult {
    let fx = fixture().await?;
    let router = stored_router(&fx).await?;
    let base = "/api/stored/mcp-clients/versioned-mcp";

    let (status, created) = send(
        &router,
        Method::POST,
        "/api/stored/mcp-clients",
        Some(json!({
            "id": "versioned-mcp",
            "name": "First config",
            "description": "Initial snapshot",
            "servers": {"local": {"type": "http", "url": "http://127.0.0.1:43121"}}
        })),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{created}");
    assert_eq!(created["name"], "First config");

    let (status, updated) = send(
        &router,
        Method::PATCH,
        base,
        Some(json!({
            "name": "Second config",
            "description": "Updated snapshot",
            "servers": {"local": {"type": "http", "url": "http://127.0.0.1:43122"}}
        })),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{updated}");
    assert_eq!(updated["name"], "Second config");

    let (status, listed) = send(&router, Method::GET, &format!("{base}/versions"), None).await?;
    assert_eq!(status, StatusCode::OK, "{listed}");
    assert_eq!(listed["total"], 2);
    assert!(listed["versions"][0]["createdAt"].as_str().is_some());
    assert!(listed["versions"][0].get("createdAtZ").is_none());
    let versions = listed["versions"]
        .as_array()
        .ok_or("versions must be an array")?;
    let first = versions
        .iter()
        .find(|version| version["versionNumber"] == 1)
        .ok_or("initial version is missing")?;
    let second = versions
        .iter()
        .find(|version| version["versionNumber"] == 2)
        .ok_or("updated version is missing")?;
    let first_id = first["id"]
        .as_str()
        .ok_or("initial version id is missing")?;
    let second_id = second["id"]
        .as_str()
        .ok_or("updated version id is missing")?;
    assert_eq!(first["name"], "First config");
    assert_eq!(second["servers"]["local"]["url"], "http://127.0.0.1:43122");

    let (status, ascending) = send(
        &router,
        Method::GET,
        &format!("{base}/versions?orderBy%5Bfield%5D=versionNumber&orderBy%5Bdirection%5D=ASC"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{ascending}");
    assert_eq!(ascending["versions"][0]["versionNumber"], 1);
    assert_eq!(ascending["versions"][1]["versionNumber"], 2);
    sqlx::query(
        "UPDATE scarlett_mcp_client_versions SET \"createdAtZ\" = CASE id WHEN $1 THEN TIMESTAMPTZ '2000-01-02 00:00:00+00' WHEN $2 THEN TIMESTAMPTZ '2000-01-01 00:00:00+00' END WHERE id IN ($1, $2)",
    )
    .bind(first_id)
    .bind(second_id)
    .execute(&fx.pool)
    .await?;
    let (status, by_date) = send(
        &router,
        Method::GET,
        &format!("{base}/versions?orderBy%5Bfield%5D=createdAt&orderBy%5Bdirection%5D=ASC"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{by_date}");
    assert_eq!(by_date["versions"][0]["versionNumber"], 2);
    assert_eq!(by_date["versions"][1]["versionNumber"], 1);
    let (status, date_page) = send(
        &router,
        Method::GET,
        &format!("{base}/versions?orderBy%5Bfield%5D=createdAt&orderBy%5Bdirection%5D=ASC&page=1&perPage=1"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{date_page}");
    assert_eq!(date_page["total"], 2);
    assert_eq!(date_page["page"], 1);
    assert_eq!(date_page["perPage"], 1);
    assert_eq!(date_page["hasMore"], false);
    assert_eq!(date_page["versions"][0]["versionNumber"], 1);

    let (status, missing_to) = send(
        &router,
        Method::GET,
        &format!("{base}/versions/compare?from={first_id}"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{missing_to}");
    assert_eq!(
        missing_to,
        json!({
            "error":"Invalid query parameters",
            "issues":[{"field":"to","message":"Invalid input: expected string, received undefined"}]
        })
    );

    let (status, compared) = send(
        &router,
        Method::GET,
        &format!("{base}/versions/compare?from={first_id}&to={second_id}"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{compared}");
    assert_eq!(compared["fromVersion"]["id"], first_id);
    assert_eq!(compared["toVersion"]["id"], second_id);
    assert_eq!(
        compared["diffs"],
        json!([
            {"field":"name","previousValue":"First config","currentValue":"Second config"},
            {"field":"description","previousValue":"Initial snapshot","currentValue":"Updated snapshot"},
            {"field":"servers","previousValue":{"local":{"type":"http","url":"http://127.0.0.1:43121"}},"currentValue":{"local":{"type":"http","url":"http://127.0.0.1:43122"}}}
        ])
    );

    let (status, activated) = send(
        &router,
        Method::POST,
        &format!("{base}/versions/{first_id}/activate"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{activated}");
    assert_eq!(activated["activeVersionId"], first_id);
    let (status, active_client) = send(&router, Method::GET, base, None).await?;
    assert_eq!(status, StatusCode::OK, "{active_client}");
    assert_eq!(active_client["name"], "First config");
    assert_eq!(active_client["activeVersionId"], first_id);

    let (status, active_delete) = send(
        &router,
        Method::DELETE,
        &format!("{base}/versions/{first_id}"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{active_delete}");
    assert_eq!(
        active_delete["error"],
        "Cannot delete the active version. Activate a different version first."
    );
    let (status, still_active_version) = send(
        &router,
        Method::GET,
        &format!("{base}/versions/{first_id}"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{still_active_version}");
    assert_eq!(still_active_version["id"], first_id);
    let (status, still_active_client) = send(&router, Method::GET, base, None).await?;
    assert_eq!(status, StatusCode::OK, "{still_active_client}");
    assert_eq!(still_active_client["activeVersionId"], first_id);
    assert_eq!(still_active_client["name"], "First config");

    let (status, deleted) = send(
        &router,
        Method::DELETE,
        &format!("{base}/versions/{second_id}"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{deleted}");
    assert_eq!(deleted["success"], true);
    let (status, missing_version) = send(
        &router,
        Method::GET,
        &format!("{base}/versions/{second_id}"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{missing_version}");
    Ok(())
}

#[tokio::test]
async fn mounted_mcp_create_and_patch_roll_back_parent_and_version_together() -> TestResult {
    let fx = fixture().await?;
    let router = stored_router(&fx).await?;
    sqlx::query(
        "ALTER TABLE scarlett_mcp_client_versions ADD CONSTRAINT mounted_reject_mcp_version CHECK (name <> 'Reject version')",
    )
    .execute(&fx.pool)
    .await?;

    let (status, create_error) = send(
        &router,
        Method::POST,
        "/api/stored/mcp-clients",
        Some(json!({
            "id": "rolled-back-mcp",
            "name": "Reject version",
            "servers": {"local": {"type": "http", "url": "http://127.0.0.1:43130"}}
        })),
    )
    .await?;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{create_error}");
    let parent_count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM scarlett_mcp_clients WHERE id='rolled-back-mcp'")
            .fetch_one(&fx.pool)
            .await?;
    let version_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM scarlett_mcp_client_versions WHERE \"mcpClientId\"='rolled-back-mcp'",
    )
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!((parent_count, version_count), (0, 0));

    let base = "/api/stored/mcp-clients/atomic-patch-mcp";
    let (status, created) = send(
        &router,
        Method::POST,
        "/api/stored/mcp-clients",
        Some(json!({
            "id": "atomic-patch-mcp",
            "name": "Original name",
            "servers": {"local": {"type": "http", "url": "http://127.0.0.1:43131"}},
            "metadata": {"revision": 1}
        })),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{created}");
    let (status, patch_error) = send(
        &router,
        Method::PATCH,
        base,
        Some(json!({"name":"Reject version","metadata":{"revision":2}})),
    )
    .await?;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{patch_error}");
    let (status, unchanged) =
        send(&router, Method::GET, &format!("{base}?status=draft"), None).await?;
    assert_eq!(status, StatusCode::OK, "{unchanged}");
    assert_eq!(unchanged["name"], "Original name");
    assert_eq!(unchanged["metadata"]["revision"], 1);
    let patch_version_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM scarlett_mcp_client_versions WHERE \"mcpClientId\"='atomic-patch-mcp'",
    )
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(patch_version_count, 1);
    Ok(())
}

#[tokio::test]
async fn mounted_mcp_patch_reads_latest_draft_after_acquiring_parent_lock() -> TestResult {
    let fx = fixture().await?;
    let router = stored_router(&fx).await?;
    let base = "/api/stored/mcp-clients/serialized-patch-mcp";
    let (status, created) = send(
        &router,
        Method::POST,
        "/api/stored/mcp-clients",
        Some(json!({
            "id": "serialized-patch-mcp",
            "name": "Initial name",
            "servers": {"local": {"type": "http", "url": "http://127.0.0.1:43150"}}
        })),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{created}");

    let mut blocker = fx.pool.begin().await?;
    sqlx::query("SELECT id FROM scarlett_mcp_clients WHERE id=$1 FOR UPDATE")
        .bind("serialized-patch-mcp")
        .execute(&mut *blocker)
        .await?;
    let blocker_pid = sqlx::query_scalar::<_, i32>("SELECT pg_backend_pid()")
        .fetch_one(&mut *blocker)
        .await?;
    let patch = tokio::spawn({
        let router = router.clone();
        async move {
            let request = Request::builder()
                .extension(crate::connection_metadata::loopback())
                .method(Method::PATCH)
                .uri(base)
                .header("host", "localhost")
                .header("origin", "http://localhost")
                .header(super::super::observability_scope::PROJECT_HEADER, V1_PROJECT)
                .header("content-type", "application/json")
                .body(Body::from(json!({"name": "Patched name"}).to_string()))
                .map_err(|error| error.to_string())?;
            let response = match router.oneshot(request).await {
                Ok(response) => response,
                Err(never) => match never {},
            };
            let status = response.status();
            let bytes = to_bytes(response.into_body(), 65_536)
                .await
                .map_err(|error| error.to_string())?;
            let body =
                serde_json::from_slice::<Value>(&bytes).map_err(|error| error.to_string())?;
            Ok::<_, String>((status, body))
        }
    });
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            let blocked: bool = sqlx::query_scalar(
                "SELECT EXISTS (SELECT 1 FROM pg_stat_activity WHERE wait_event_type='Lock' AND query LIKE '%FROM scarlett_mcp_clients p%FOR UPDATE%' AND $1=ANY(pg_blocking_pids(pid)))",
            )
            .bind(blocker_pid)
            .fetch_one(&fx.pool)
            .await?;
            if blocked {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        Ok::<_, sqlx::Error>(())
    })
    .await??;
    sqlx::query("INSERT INTO scarlett_mcp_client_versions (id, \"mcpClientId\", \"versionNumber\", name, servers, \"changedFields\", \"changeMessage\", \"createdAt\") VALUES ('serialized-patch-concurrent-version', $1, 2, 'Concurrent name', $2, '[\"servers\"]'::jsonb, 'Concurrent update', now())")
        .bind("serialized-patch-mcp")
        .bind(json!({"local": {"type": "http", "url": "http://127.0.0.1:43151"}}))
        .execute(&mut *blocker)
        .await?;
    blocker.commit().await?;

    let patch_result = patch.await.map_err(std::io::Error::other)?;
    let (status, updated) = patch_result.map_err(std::io::Error::other)?;
    assert_eq!(status, StatusCode::OK, "{updated}");
    assert_eq!(updated["name"], "Patched name");
    assert_eq!(updated["servers"]["local"]["url"], "http://127.0.0.1:43151");
    let version_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM scarlett_mcp_client_versions WHERE \"mcpClientId\"='serialized-patch-mcp'",
    )
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(version_count, 3);
    Ok(())
}

#[tokio::test]
async fn mounted_stored_mcp_versions_reject_cross_origin_without_writing() -> TestResult {
    let fx = fixture().await?;
    let router = stored_router(&fx).await?;
    let (status, created) = send(
        &router,
        Method::POST,
        "/api/stored/mcp-clients",
        Some(json!({
            "id": "origin-guard-mcp",
            "name": "Origin guard",
            "servers": {"local": {"type": "http", "url": "http://127.0.0.1:43140"}}
        })),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{created}");
    let mut request = Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method(Method::POST)
        .uri("/api/stored/mcp-clients/origin-guard-mcp/versions")
        .header("host", "localhost")
        .header("origin", "http://evil.example")
        .body(Body::from("{}"))?;
    request.headers_mut().insert(
        axum::http::header::CONTENT_TYPE,
        "application/json".parse()?,
    );
    let (parts, body) = router.clone().oneshot(request).await?.into_parts();
    let status = parts.status;
    let bytes = to_bytes(body, 1024 * 1024).await?;
    let denied: Value = serde_json::from_slice(&bytes)?;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "{denied}");
    assert_eq!(denied["error"], "Authentication required.");
    let count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM scarlett_mcp_client_versions WHERE \"mcpClientId\"='origin-guard-mcp'",
    )
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(count, 1);
    Ok(())
}

#[tokio::test]
async fn mounted_stored_mcp_version_restore_replaces_active_config() -> TestResult {
    let fx = fixture().await?;
    let router = stored_router(&fx).await?;
    let base = "/api/stored/mcp-clients/restore-mcp";

    let (status, created) = send(
        &router,
        Method::POST,
        "/api/stored/mcp-clients",
        Some(json!({
            "id": "restore-mcp",
            "name": "Restorable config",
            "description": "Original snapshot",
            "servers": {"local": {"type": "http", "url": "http://127.0.0.1:43123"}}
        })),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{created}");
    let (status, changed) = send(
        &router,
        Method::PATCH,
        base,
        Some(json!({
            "name": "Current config",
            "description": "Changed snapshot",
            "servers": {"local": {"type": "http", "url": "http://127.0.0.1:43124"}}
        })),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{changed}");

    let (status, listed) = send(&router, Method::GET, &format!("{base}/versions"), None).await?;
    assert_eq!(status, StatusCode::OK, "{listed}");
    let versions = listed["versions"]
        .as_array()
        .ok_or("versions must be an array")?;
    let original = versions
        .iter()
        .find(|version| version["versionNumber"] == 1)
        .ok_or("original version is missing")?;
    let current = versions
        .iter()
        .find(|version| version["versionNumber"] == 2)
        .ok_or("current version is missing")?;
    let original_id = original["id"]
        .as_str()
        .ok_or("original version id is missing")?;
    let current_id = current["id"]
        .as_str()
        .ok_or("current version id is missing")?;

    let (status, activated) = send(
        &router,
        Method::POST,
        &format!("{base}/versions/{current_id}/activate"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{activated}");
    let (status, restored) = send(
        &router,
        Method::POST,
        &format!("{base}/versions/{original_id}/restore"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{restored}");
    assert_eq!(restored["versionNumber"], 3);
    let (status, retained_versions) =
        send(&router, Method::GET, &format!("{base}/versions"), None).await?;
    assert_eq!(status, StatusCode::OK, "{retained_versions}");
    assert_eq!(retained_versions["total"], 3);
    assert_eq!(restored["name"], "Restorable config");
    assert_eq!(restored["description"], "Original snapshot");
    assert_eq!(
        restored["servers"]["local"]["url"],
        "http://127.0.0.1:43123"
    );
    assert_eq!(restored["changeMessage"], "Restored from version 1");
    assert!(restored["createdAt"].as_str().is_some());
    assert!(restored.get("createdAtZ").is_none());
    let _restored_id = restored["id"]
        .as_str()
        .ok_or("restored version id is missing")?;

    let (status, client) = send(&router, Method::GET, base, None).await?;
    assert_eq!(status, StatusCode::OK, "{client}");
    assert_eq!(client["name"], "Current config");
    assert_eq!(client["description"], "Changed snapshot");
    assert_eq!(client["servers"]["local"]["url"], "http://127.0.0.1:43124");
    assert_eq!(client["activeVersionId"], current_id);

    let (status, draft) = send(&router, Method::GET, &format!("{base}?status=draft"), None).await?;
    assert_eq!(status, StatusCode::OK, "{draft}");
    assert_eq!(draft["name"], "Restorable config");
    assert_eq!(draft["description"], "Original snapshot");
    assert_eq!(draft["servers"]["local"]["url"], "http://127.0.0.1:43123");
    assert!(draft["resolvedVersionId"].is_string());
    let restored_id = retained_versions["versions"]
        .as_array()
        .and_then(|versions| {
            versions
                .iter()
                .find(|version| version["versionNumber"] == 3)
        })
        .and_then(|version| version["id"].as_str())
        .ok_or("restored draft version is missing from the version list")?;
    assert_eq!(draft["name"], restored["name"]);
    assert_eq!(draft["description"], restored["description"]);
    assert_eq!(draft["servers"], restored["servers"]);
    assert_eq!(draft["name"], "Restorable config");
    assert_eq!(restored_id, restored["id"]);
    assert_ne!(restored_id, current_id);
    assert_eq!(client["activeVersionId"], current_id);
    Ok(())
}
