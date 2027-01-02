use super::*;

#[tokio::test]
async fn mounted_stored_mcp_version_get_returns_updated_persisted_version_only_for_owner()
-> TestResult {
    let fx = fixture().await?;
    let router = stored_router(&fx).await?;
    let first_id = "mcp-version-get-owner";
    let second_id = "mcp-version-get-other";
    let mut initial_version_id = None;

    for (id, name, url) in [
        (first_id, "Initial owner config", "http://127.0.0.1:43131"),
        (second_id, "Other client config", "http://127.0.0.1:43132"),
    ] {
        let (status, created) = send(
            &router,
            Method::POST,
            "/api/stored/mcp-clients",
            Some(json!({
                "id": id,
                "name": name,
                "description": "Created snapshot",
                "servers": {"local": {"type": "http", "url": url}}
            })),
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{created}");
        assert_eq!(created["id"], id);
        assert!(created["resolvedVersionId"].is_string());
        if id == first_id {
            let (status, listed) = send(
                &router,
                Method::GET,
                &format!("/api/stored/mcp-clients/{first_id}/versions"),
                None,
            )
            .await?;
            assert_eq!(status, StatusCode::OK, "{listed}");
            initial_version_id = listed["versions"]
                .as_array()
                .and_then(|versions| {
                    versions
                        .iter()
                        .find(|version| version["versionNumber"] == 1)
                })
                .and_then(|version| version["id"].as_str())
                .map(str::to_owned);
        }
    }
    let initial_version_id = initial_version_id.ok_or("owner MCP client was not created")?;

    let base = format!("/api/stored/mcp-clients/{first_id}");
    let (status, updated) = send(
        &router,
        Method::PATCH,
        &base,
        Some(json!({
            "name": "Persisted owner update",
            "description": "Created by the mounted PATCH route",
            "servers": {"local": {"type": "http", "url": "http://127.0.0.1:43133"}}
        })),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{updated}");
    assert!(updated["resolvedVersionId"].is_string());
    let (status, listed) = send(
        &router,
        Method::GET,
        &format!("/api/stored/mcp-clients/{first_id}/versions"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{listed}");
    let version_id = listed["versions"]
        .as_array()
        .and_then(|versions| {
            versions
                .iter()
                .find(|version| version["versionNumber"] == 2)
        })
        .and_then(|version| version["id"].as_str())
        .ok_or("PATCH did not persist a version 2")?
        .to_owned();

    let initial_detail_path = format!("{base}/versions/{initial_version_id}");
    let (status, initial_detail) = send(&router, Method::GET, &initial_detail_path, None).await?;
    assert_eq!(status, StatusCode::OK, "{initial_detail}");
    assert_eq!(initial_detail["id"], initial_version_id);
    assert_eq!(initial_detail["mcpClientId"], first_id);
    assert_eq!(initial_detail["versionNumber"], 1);
    assert_eq!(initial_detail["name"], "Initial owner config");
    assert_eq!(initial_detail["description"], "Created snapshot");
    assert_eq!(
        initial_detail["servers"]["local"]["url"],
        "http://127.0.0.1:43131"
    );

    let detail_path = format!("{base}/versions/{version_id}");
    let (status, detail) = send(&router, Method::GET, &detail_path, None).await?;
    assert_eq!(status, StatusCode::OK, "{detail}");
    assert_eq!(detail["id"], version_id);
    assert_eq!(detail["mcpClientId"], first_id);
    assert_eq!(detail["versionNumber"], 2);
    assert_eq!(detail["name"], "Persisted owner update");
    assert_eq!(detail["description"], "Created by the mounted PATCH route");
    assert_eq!(detail["servers"]["local"]["url"], "http://127.0.0.1:43133");
    assert_eq!(
        detail["changedFields"],
        json!(["name", "description", "servers"])
    );
    assert_eq!(detail["changeMessage"], "Auto-saved after edit");

    let persisted: Value = sqlx::query_scalar(
        "SELECT to_jsonb(v) FROM scarlett_mcp_client_versions v WHERE v.id=$1 AND v.\"mcpClientId\"=$2",
    )
    .bind(&version_id)
    .bind(first_id)
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(persisted["id"], detail["id"]);
    assert_eq!(persisted["versionNumber"], detail["versionNumber"]);
    assert_eq!(persisted["name"], detail["name"]);
    assert_eq!(persisted["description"], detail["description"]);
    assert_eq!(persisted["servers"], detail["servers"]);
    assert_eq!(persisted["changeMessage"], detail["changeMessage"]);

    let other_path = format!("/api/stored/mcp-clients/{second_id}/versions/{version_id}");
    let (status, denied) = send(&router, Method::GET, &other_path, None).await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{denied}");
    assert_eq!(
        denied["error"],
        format!("Version with id {version_id} not found for MCP client {second_id}")
    );
    Ok(())
}
