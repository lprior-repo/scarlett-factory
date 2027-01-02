use super::*;

#[tokio::test]
async fn report_schedule_round_trips_through_production_handler() -> TestResult {
    let fx = fixture().await?;
    let router = stored_router(&fx).await?;
    let body = json!({"id":"daily-review","reportKind":"daily","cron":"0 8 * * *","timezone":"UTC"});
    let (status, created) = send(&router, Method::POST, "/api/schedules", Some(body)).await?;
    assert_eq!(status, StatusCode::OK, "{created}");
    assert_eq!(created["reportKind"], "daily");
    let id = created["id"].as_str().ok_or("missing report schedule id")?;
    let (status, fetched) = send(&router, Method::GET, &format!("/api/schedules/{id}"), None).await?;
    assert_eq!(status, StatusCode::OK, "{fetched}");
    assert_eq!(fetched["reportKind"], "daily");
    assert_eq!(fetched["cron"], "0 8 * * *");
    Ok(())
}

#[tokio::test]
async fn production_router_creates_and_reads_normalized_workflow_schedule() -> TestResult {
    let fx = fixture().await?;
    let router = stored_router(&fx).await?;
    let run_at = chrono::Utc::now().timestamp_millis() + 60_000;
    let body = json!({
        "id": " Route Evidence Schedule ",
        "workflowId": "code-agent-input-processor",
        "runAt": run_at,
        "inputData": {"phase": "input", "messages": [{"role": "user", "content": "route-evidence"}]},
        "metadata": {"source": "mounted-production-router"}
    });

    let (status, created) =
        send(&router, Method::POST, "/api/schedules", Some(body.clone())).await?;
    assert_eq!(status, StatusCode::OK, "{created}");
    assert_eq!(created["id"], "schedule_route-evidence-schedule");
    assert_eq!(created["workflowId"], "code-agent-input-processor");
    assert_eq!(created["runAt"], run_at);
    assert_eq!(created["nextFireAt"], run_at);
    assert_eq!(created["status"], "active");
    assert_eq!(created["inputData"], body["inputData"]);
    assert_eq!(created["metadata"], body["metadata"]);

    let (status, fetched) = send(
        &router,
        Method::GET,
        "/api/schedules/schedule_route-evidence-schedule",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{fetched}");
    assert_eq!(fetched, created);

    let mut duplicate = body;
    duplicate["inputData"] = json!({"replacement": true});
    let (status, conflict) = send(&router, Method::POST, "/api/schedules", Some(duplicate)).await?;
    assert_eq!(status, StatusCode::CONFLICT, "{conflict}");
    let (status, retained) = send(
        &router,
        Method::GET,
        "/api/schedules/schedule_route-evidence-schedule",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{retained}");
    assert_eq!(retained["inputData"], created["inputData"]);
    let (status, paused) = send(
        &router,
        Method::POST,
        "/api/schedules/schedule_route-evidence-schedule/pause",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{paused}");
    assert_eq!(paused["status"], "paused");
    let (status, resumed) = send(
        &router,
        Method::POST,
        "/api/schedules/schedule_route-evidence-schedule/resume",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{resumed}");
    assert_eq!(resumed["status"], "active");
    Ok(())
}

#[tokio::test]
async fn production_router_posts_stored_mcp_version_snapshot() -> TestResult {
    let fx = fixture().await?;
    let router = stored_router(&fx).await?;
    let id = "route-evidence-mcp";
    let base = format!("/api/stored/mcp-clients/{id}");
    let config = json!({
        "id": id,
        "name": "Mounted version target",
        "description": "Stable MCP configuration",
        "servers": {
            "local": {"type": "http", "url": "http://127.0.0.1:43129", "timeout": 1750}
        },
        "authorId": "route-evidence-owner",
        "metadata": {"purpose": "version-post"}
    });

    let (status, created) = send(
        &router,
        Method::POST,
        "/api/stored/mcp-clients",
        Some(config.clone()),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{created}");
    assert_eq!(created["id"], id);
    assert_eq!(created["name"], config["name"]);
    assert_eq!(created["servers"], config["servers"]);

    let (status, version) = send(
        &router,
        Method::POST,
        &format!("{base}/versions"),
        Some(json!({"changeMessage": "Explicit version snapshot"})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{version}");
    assert_eq!(version["versionNumber"], 2);
    assert_eq!(version["name"], config["name"]);
    assert_eq!(version["description"], config["description"]);
    assert_eq!(version["servers"], config["servers"]);
    assert_eq!(version["changedFields"], json!([]));
    assert_eq!(version["changeMessage"], "Explicit version snapshot");
    let version_id = version["id"].as_str().ok_or("created version id missing")?;

    let (status, listed) = send(&router, Method::GET, &format!("{base}/versions"), None).await?;
    assert_eq!(status, StatusCode::OK, "{listed}");
    assert_eq!(listed["total"], 2);
    let versions = listed["versions"]
        .as_array()
        .ok_or("versions must be an array")?;
    assert_eq!(versions.len(), 2);
    let posted = versions
        .iter()
        .find(|item| item["id"] == version_id)
        .ok_or("posted MCP version missing from collection")?;
    assert_eq!(posted["versionNumber"], 2);
    assert_eq!(posted["servers"], config["servers"]);
    assert_eq!(posted["changeMessage"], "Explicit version snapshot");

    let (status, retained) =
        send(&router, Method::GET, &format!("{base}?status=draft"), None).await?;
    assert_eq!(status, StatusCode::OK, "{retained}");
    assert_eq!(retained["name"], config["name"]);
    assert_eq!(retained["servers"], config["servers"]);
    Ok(())
}
