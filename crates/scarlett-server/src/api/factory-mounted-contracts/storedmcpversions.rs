use super::*;

#[tokio::test]
async fn mounted_stored_mcp_versions_compare_activate_and_delete() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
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

    let compare_path = format!("{base}/versions/compare?from={first_id}&to={second_id}");
    let (status, compared) = send(&router, Method::GET, &compare_path, None).await?;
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
    let (status, still_active) = send(&router, Method::GET, base, None).await?;
    assert_eq!(status, StatusCode::OK, "{still_active}");
    assert_eq!(still_active["activeVersionId"], first_id);

    let (status, activated) = send(
        &router,
        Method::POST,
        &format!("{base}/versions/{second_id}/activate"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{activated}");
    let (status, deleted) = send(
        &router,
        Method::DELETE,
        &format!("{base}/versions/{first_id}"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{deleted}");
    let (status, missing) = send(
        &router,
        Method::GET,
        &format!("{base}/versions/{first_id}"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{missing}");
    Ok(())
}

#[tokio::test]
async fn mounted_stored_mcp_version_restore_replaces_active_config() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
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
    assert_eq!(draft["resolvedVersionId"], restored["id"]);
    Ok(())
}
