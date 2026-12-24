use super::*;

const RESOURCE_SESSION: &str = "00000000-0000-4000-8000-00000000c101";
const RESOURCE_PEER_SESSION: &str = "mounted-controllerresources-peer";
const RESOURCE_THREAD: &str = "mounted-controllerresources-thread";
const RESOURCE_PEER_THREAD: &str = "mounted-controllerresources-peer-thread";
const RESOURCE_SWITCHED_THREAD: &str = "mounted-controllerresources-switched-thread";

#[tokio::test]
async fn controller_resource_switch_reads_back_and_stays_session_scoped() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    sqlx::query(
        "INSERT INTO factory_projects (id, org_id, created_by, name, created_at, updated_at) VALUES ($1::uuid, 'local', 'local', 'Mounted resource target', now(), now())",
    )
    .bind(RESOURCE_SESSION)
    .execute(&fx.pool)
    .await?;
    let historical_resource = "00000000-0000-4000-8000-00000000c102";
    sqlx::query(
        "INSERT INTO factory_projects (id, org_id, created_by, name, created_at, updated_at) VALUES ($1::uuid, 'local', 'local', 'Historical resource', now(), now())",
    )
    .bind(historical_resource)
    .execute(&fx.pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO scarlett_threads (id, "resourceId", title, metadata, "createdAt", "updatedAt", "createdAtZ", "updatedAtZ") VALUES ('mounted-controllerresources-historical-thread', '00000000-0000-4000-8000-00000000c102', 'Historical thread', '{}'::jsonb, now(), now(), now(), now())"#,
    )
    .execute(&fx.pool)
    .await?;
    sqlx::query("DELETE FROM factory_projects WHERE id = $1::uuid")
        .bind(historical_resource)
        .execute(&fx.pool)
        .await?;
    let historical_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM scarlett_threads WHERE id = 'mounted-controllerresources-historical-thread'",
    )
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(
        historical_count, 1,
        "project deletion preserves historical threads"
    );
    sqlx::query(
        r#"INSERT INTO scarlett_threads (id, "resourceId", title, metadata, "createdAt", "updatedAt", "createdAtZ", "updatedAtZ") VALUES ('mounted-controllerresources-forked-thread', 'mounted-forked-resource', 'Forked thread', '{"forkedSubagent":true}'::jsonb, now(), now(), now(), now())"#,
    )
    .execute(&fx.pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO scarlett_threads (id, "resourceId", title, metadata, "createdAt", "updatedAt", "createdAtZ", "updatedAtZ") VALUES ('mounted-controllerresources-unreachable-thread', '00000000-0000-4000-8000-00000000c102', 'Unreachable thread', '{}'::jsonb, now(), now(), now(), now())"#,
    )
    .execute(&fx.pool)
    .await?;

    for (session_id, thread_id) in [
        (RESOURCE_SESSION, RESOURCE_THREAD),
        (RESOURCE_PEER_SESSION, RESOURCE_PEER_THREAD),
    ] {
        let (status, created) = send(
            &router,
            Method::POST,
            "/api/agent-controller/code/sessions",
            Some(json!({"sessionId":session_id,"resourceId":"local","threadId":thread_id})),
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{created}");
        assert_eq!(created["resourceId"], "local");
        assert_eq!(created["threadId"], thread_id);
    }

    let (status, refused) = send(
        &router,
        Method::POST,
        &format!("/api/agent-controller/code/sessions/{RESOURCE_SESSION}/resource"),
        Some(json!({"newResourceId":""})),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{refused}");
    let (status, unchanged) = send(
        &router,
        Method::GET,
        &format!("/api/agent-controller/code/sessions/{RESOURCE_SESSION}"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{unchanged}");
    assert_eq!(unchanged["resourceId"], "local");

    let (status, switched) = send(
        &router,
        Method::POST,
        &format!("/api/agent-controller/code/sessions/{RESOURCE_SESSION}/resource"),
        Some(json!({"newResourceId":RESOURCE_SESSION})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{switched}");
    assert_eq!(switched, json!({"ok":true}));

    let (status, rebound) = send(
        &router,
        Method::POST,
        "/api/agent-controller/code/sessions",
        Some(json!({"sessionId":RESOURCE_SESSION,"threadId":RESOURCE_SWITCHED_THREAD})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{rebound}");
    assert_eq!(rebound["resourceId"], RESOURCE_SESSION);
    assert_eq!(rebound["threadId"], RESOURCE_SWITCHED_THREAD);

    let (status, switched_session) = send(
        &router,
        Method::GET,
        &format!("/api/agent-controller/code/sessions/{RESOURCE_SESSION}"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{switched_session}");
    assert_eq!(switched_session["resourceId"], RESOURCE_SESSION);
    assert_eq!(switched_session["threadId"], RESOURCE_SWITCHED_THREAD);

    let (status, peer_session) = send(
        &router,
        Method::GET,
        &format!("/api/agent-controller/code/sessions/{RESOURCE_PEER_SESSION}"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{peer_session}");
    assert_eq!(peer_session["resourceId"], "local");
    assert_eq!(peer_session["threadId"], RESOURCE_PEER_THREAD);

    let (status, resources) = send(
        &router,
        Method::GET,
        &format!("/api/agent-controller/code/sessions/{RESOURCE_SESSION}/resources"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{resources}");
    let resource_ids = resources["resourceIds"]
        .as_array()
        .ok_or("controller resource response omitted resourceIds")?;
    assert!(resource_ids.iter().any(|id| id == "local"), "{resources}");
    assert!(
        resource_ids.iter().any(|id| id == RESOURCE_SESSION),
        "{resources}"
    );
    assert!(
        !resource_ids
            .iter()
            .any(|id| id == "mounted-forked-resource"),
        "{resources}"
    );
    assert!(
        !resource_ids
            .iter()
            .any(|id| id == "00000000-0000-4000-8000-00000000c102"),
        "{resources}"
    );
    assert!(
        resource_ids.windows(2).all(|pair| matches!(
            (pair[0].as_str(), pair[1].as_str()), (Some(a), Some(b)) if a < b
        )),
        "{resources}"
    );
    Ok(())
}

#[tokio::test]
async fn controller_permission_updates_read_back_and_do_not_leak_between_sessions() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    for (session_id, thread_id) in [
        (
            "mounted-controllerresources-permissions-a",
            "mounted-controllerresources-permissions-thread-a",
        ),
        (
            "mounted-controllerresources-permissions-b",
            "mounted-controllerresources-permissions-thread-b",
        ),
    ] {
        let (status, created) = send(
            &router,
            Method::POST,
            "/api/agent-controller/code/sessions",
            Some(json!({"sessionId":session_id,"resourceId":"local","threadId":thread_id})),
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{created}");
    }

    for (kind, body) in [
        ("tool", json!({"toolName":"mounted_tool","policy":"allow"})),
        ("category", json!({"category":"execute","policy":"allow"})),
    ] {
        for (host, origin) in [
            ("localhost", "https://untrusted.invalid"),
            ("untrusted.invalid", "http://localhost"),
        ] {
            let request = Request::put(format!(
                "/api/agent-controller/code/sessions/mounted-controllerresources-permissions-a/permissions/{kind}"
            ))
            .header(header::HOST, host)
            .header(header::ORIGIN, origin)
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body.to_string()))?;
            let response = router.clone().oneshot(request).await?;
            assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        }
    }
    for session_id in [
        "mounted-controllerresources-permissions-a",
        "mounted-controllerresources-permissions-b",
    ] {
        let (status, rules) = send(
            &router,
            Method::GET,
            &format!("/api/agent-controller/code/sessions/{session_id}/permissions"),
            None,
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{rules}");
        assert_eq!(rules, json!({"categories":{},"tools":{}}));
    }

    for (path, body) in [
        (
            "/api/agent-controller/code/sessions/mounted-controllerresources-permissions-a/permissions/tool",
            json!({"toolName":"mounted_tool","policy":"ask"}),
        ),
        (
            "/api/agent-controller/code/sessions/mounted-controllerresources-permissions-a/permissions/category",
            json!({"category":"execute","policy":"deny"}),
        ),
    ] {
        let (status, updated) = send(&router, Method::PUT, path, Some(body)).await?;
        assert_eq!(status, StatusCode::OK, "{updated}");
        assert_eq!(updated, json!({"ok":true}));
    }

    let (status, updated_rules) = send(
        &router,
        Method::GET,
        "/api/agent-controller/code/sessions/mounted-controllerresources-permissions-a/permissions",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{updated_rules}");
    assert_eq!(
        updated_rules,
        json!({"categories":{"execute":"deny"},"tools":{"mounted_tool":"ask"}})
    );

    let (status, peer_rules) = send(
        &router,
        Method::GET,
        "/api/agent-controller/code/sessions/mounted-controllerresources-permissions-b/permissions",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{peer_rules}");
    assert_eq!(peer_rules, json!({"categories":{},"tools":{}}));

    for (path, body) in [
        (
            "/api/agent-controller/code/sessions/mounted-controllerresources-permissions-a/permissions/tool",
            json!({"toolName":"mounted_tool","policy":"allow"}),
        ),
        (
            "/api/agent-controller/code/sessions/mounted-controllerresources-permissions-a/permissions/category",
            json!({"category":"execute","policy":"ask"}),
        ),
    ] {
        let (status, updated) = send(&router, Method::PUT, path, Some(body)).await?;
        assert_eq!(status, StatusCode::OK, "{updated}");
        assert_eq!(updated, json!({"ok":true}));
    }

    let (status, final_rules) = send(
        &router,
        Method::GET,
        "/api/agent-controller/code/sessions/mounted-controllerresources-permissions-a/permissions",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{final_rules}");
    assert_eq!(
        final_rules,
        json!({"categories":{"execute":"ask"},"tools":{"mounted_tool":"allow"}})
    );

    let stored_thread_rules: Value = sqlx::query_scalar(
        "SELECT metadata->'permissionRules' FROM scarlett_threads WHERE id = $1 AND \"resourceId\" = 'local'",
    )
    .bind("mounted-controllerresources-permissions-thread-a")
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(stored_thread_rules, final_rules);
    let (status, peer) = send(
        &router,
        Method::GET,
        "/api/agent-controller/code/sessions/mounted-controllerresources-permissions-b/permissions",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{peer}");
    assert_eq!(peer, peer_rules);
    Ok(())
}
