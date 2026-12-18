use super::*;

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
    assert_eq!(updated["description"], "Updated mounted configuration");
    assert_eq!(updated["servers"]["local"]["url"], "http://127.0.0.1:9998");
    assert_eq!(updated["authorId"], "mounted-author");
    assert_eq!(updated["metadata"]["revision"], 2);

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
