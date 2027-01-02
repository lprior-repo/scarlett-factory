use super::*;

async fn seed_thread_with_metadata(
    pool: &sqlx::PgPool,
    id: &str,
    resource_id: &str,
    metadata: Value,
) -> TestResult {
    sqlx::query(
        r#"INSERT INTO scarlett_threads (id, "resourceId", title, metadata, "createdAt", "updatedAt", "createdAtZ", "updatedAtZ")
           VALUES ($1, $2, $3, $4, '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')"#,
    )
    .bind(id)
    .bind(resource_id)
    .bind(format!("Mounted memory {id}"))
    .bind(metadata)
    .execute(pool)
    .await?;
    Ok(())
}

async fn seed_point(
    pool: &sqlx::PgPool,
    id: &str,
    thread_id: &str,
    resource_id: &str,
) -> TestResult {
    let content = json!({"format": 2, "parts": [{"type": "text", "text": id}]});
    sqlx::query(
        r#"INSERT INTO scarlett_messages (id, thread_id, content, role, type, "createdAt", "createdAtZ", "resourceId")
           VALUES ($1, $2, $3, 'user', 'v2', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z', $4)"#,
    )
    .bind(id)
    .bind(thread_id)
    .bind(content.to_string())
    .bind(resource_id)
    .execute(pool)
    .await?;
    Ok(())
}

fn assert_reserved_conflict(status: StatusCode, body: &Value, key: &str) {
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(
        body["error"]["code"],
        json!("BRANCH_MUTATION_CONFLICT"),
        "{body}"
    );
    assert_eq!(
        body["error"]["message"],
        json!(format!(
            "Thread metadata key \"{key}\" is reserved for Mastra-managed memory state."
        )),
        "{body}"
    );
}

#[tokio::test]
async fn mounted_memory_status_reports_local_memory_type_on_both_aliases() -> TestResult {
    let fx = fixture().await?;
    let router = memory_router(&fx).await?;
    for path in [
        "/api/memory/status?agentId=code-agent",
        "/api/memory/network/status?agentId=code-agent",
    ] {
        let (status, body) = send(&router, Method::GET, path, None).await?;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(
            body,
            json!({"result": true, "memoryType": "local"}),
            "{path}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn mounted_memory_rejects_reserved_metadata_on_create_update_clone_and_branch() -> TestResult
{
    let fx = fixture().await?;
    let router = memory_router(&fx).await?;
    let resource_id = "memory-ma07-reserved-resource";
    seed_thread_with_metadata(
        &fx.pool,
        "memory-ma07-reserved-source",
        resource_id,
        json!({"memoryTokenLimiter": {"limit": 10}, "owner": "stored"}),
    )
    .await?;
    seed_point(
        &fx.pool,
        "memory-ma07-reserved-point",
        "memory-ma07-reserved-source",
        resource_id,
    )
    .await?;

    let (status, body) = send(
        &router,
        Method::POST,
        "/api/memory/threads?agentId=code-agent",
        Some(json!({"resourceId":resource_id,"metadata":{"memoryTokenLimiter":{"limit":99}}})),
    )
    .await?;
    assert_reserved_conflict(status, &body, "memoryTokenLimiter");

    let (status, body) = send(
        &router,
        Method::PATCH,
        "/api/memory/threads/memory-ma07-reserved-source?agentId=code-agent",
        Some(json!({"metadata":{"memoryTokenLimiter":{"limit":99}}})),
    )
    .await?;
    assert_reserved_conflict(status, &body, "memoryTokenLimiter");

    let (status, body) = send(
        &router,
        Method::POST,
        "/api/memory/threads/memory-ma07-reserved-source/clone?agentId=code-agent",
        Some(json!({"newThreadId":"memory-ma07-reserved-clone","metadata":{"__mastra_thread_branch":{}}})),
    )
    .await?;
    assert_reserved_conflict(status, &body, "__mastra_thread_branch");

    for key in ["__mastra_thread_branch_state", "workingMemory"] {
        let (status, body) = send(
            &router,
            Method::POST,
            "/api/memory/threads/memory-ma07-reserved-source/branch",
            Some(json!({"branchPointMessageId":"memory-ma07-reserved-point","metadata":{key: {}}})),
        )
        .await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{key} {body}");
        assert_eq!(body["error"], json!("Invalid request body"), "{key} {body}");
        assert_eq!(
            body["issues"][0]["field"],
            json!(format!("metadata.{key}")),
            "{key} {body}"
        );
        assert_eq!(
            body["issues"][0]["message"],
            json!(format!(
                "Thread metadata key \"{key}\" cannot be set when creating a branch."
            )),
            "{key} {body}"
        );
    }

    let (status, body) = send(
        &router,
        Method::PATCH,
        "/api/memory/threads/memory-ma07-reserved-source?agentId=code-agent",
        Some(json!({"metadata":{"memoryTokenLimiter":{"limit":10},"owner":"updated"}})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["metadata"]["memoryTokenLimiter"], json!({"limit":10}));
    assert_eq!(body["metadata"]["owner"], json!("updated"));
    Ok(())
}

#[tokio::test]
async fn mounted_memory_create_and_update_preserve_server_owned_metadata() -> TestResult {
    let fx = fixture().await?;
    let router = memory_router(&fx).await?;
    let resource_id = "memory-ma07-server-owned-resource";
    let (status, body) = send(
        &router,
        Method::POST,
        "/api/memory/threads?agentId=code-agent",
        Some(json!({"threadId":"memory-ma07-server-owned","resourceId":resource_id,"metadata":{"permissionRules":{"admin":true},"toolGrants":["search"],"sessionPreferencesTheme":"dark","owner":"client"}})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["metadata"]["owner"], json!("client"));
    assert!(body["metadata"].get("permissionRules").is_none(), "{body}");
    assert!(body["metadata"].get("toolGrants").is_none(), "{body}");
    assert!(
        body["metadata"].get("sessionPreferencesTheme").is_none(),
        "{body}"
    );

    sqlx::query(
        r#"UPDATE scarlett_threads SET metadata = metadata || '{"permissionRules":{"admin":true},"sessionPreferencesTheme":"dark"}'::jsonb WHERE id='memory-ma07-server-owned'"#,
    )
    .execute(&fx.pool)
    .await?;

    let (status, body) = send(
        &router,
        Method::PATCH,
        "/api/memory/threads/memory-ma07-server-owned?agentId=code-agent",
        Some(json!({"metadata":{"owner":"updated","permissionRules":{"admin":false}}})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["metadata"]["owner"], json!("updated"));
    assert_eq!(body["metadata"]["permissionRules"], json!({"admin":true}));
    assert_eq!(body["metadata"]["sessionPreferencesTheme"], json!("dark"));

    let (status, body) = send(
        &router,
        Method::PATCH,
        "/api/memory/threads/memory-ma07-server-owned?agentId=code-agent",
        Some(json!({"title":"Renamed only"})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["title"], json!("Renamed only"));
    assert_eq!(body["metadata"]["owner"], json!("updated"));
    assert_eq!(body["metadata"]["permissionRules"], json!({"admin":true}));
    assert_eq!(body["metadata"]["sessionPreferencesTheme"], json!("dark"));

    let (status, body) = send(
        &router,
        Method::POST,
        "/api/memory/threads?agentId=code-agent",
        Some(json!({"threadId":"memory-ma07-server-owned","resourceId":resource_id,"title":"Recreated"})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["metadata"]["permissionRules"], json!({"admin":true}));
    assert_eq!(body["metadata"]["sessionPreferencesTheme"], json!("dark"));
    assert!(body["metadata"].get("owner").is_none(), "{body}");
    Ok(())
}

#[tokio::test]
async fn mounted_memory_clone_strips_server_owned_metadata() -> TestResult {
    let fx = fixture().await?;
    let router = memory_router(&fx).await?;
    let resource_id = "memory-ma07-clone-metadata-resource";
    seed_thread_with_metadata(
        &fx.pool,
        "memory-ma07-clone-metadata-source",
        resource_id,
        json!({"workingMemory":"note"}),
    )
    .await?;
    let (status, body) = send(
        &router,
        Method::POST,
        "/api/memory/threads/memory-ma07-clone-metadata-source/clone?agentId=code-agent",
        Some(json!({"newThreadId":"memory-ma07-clone-metadata-child","metadata":{"toolGrants":["x"],"owner":"client"}})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["thread"]["metadata"]["owner"], json!("client"));
    assert_eq!(body["thread"]["metadata"]["workingMemory"], json!("note"));
    assert!(
        body["thread"]["metadata"].get("toolGrants").is_none(),
        "{body}"
    );
    Ok(())
}

#[tokio::test]
async fn mounted_memory_branch_errors_match_upstream_messages() -> TestResult {
    let fx = fixture().await?;
    let router = memory_router(&fx).await?;
    let resource_id = "memory-ma07-branch-errors-resource";
    seed_thread_with_metadata(
        &fx.pool,
        "memory-ma07-branch-errors-source",
        resource_id,
        json!({}),
    )
    .await?;
    seed_point(
        &fx.pool,
        "memory-ma07-branch-errors-point",
        "memory-ma07-branch-errors-source",
        resource_id,
    )
    .await?;

    let (status, body) = send(
        &router,
        Method::POST,
        "/api/memory/threads/memory-ma07-branch-errors-source/branch",
        Some(json!({"branchPointMessageId":"memory-ma07-branch-errors-missing"})),
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert_eq!(body["error"]["code"], json!("BRANCH_NOT_FOUND"));
    assert_eq!(
        body["error"]["message"],
        json!("The requested thread branch is unavailable.")
    );

    for (method, path) in [
        (
            Method::POST,
            "/api/memory/threads/memory-ma07-branch-errors-absent/branch",
        ),
        (
            Method::GET,
            "/api/memory/threads/memory-ma07-branch-errors-absent/branches",
        ),
        (
            Method::GET,
            "/api/memory/threads/memory-ma07-branch-errors-absent/parent",
        ),
        (
            Method::GET,
            "/api/memory/threads/memory-ma07-branch-errors-absent/branch-history",
        ),
    ] {
        let body = if method == Method::POST {
            Some(json!({"branchPointMessageId":"memory-ma07-branch-errors-point"}))
        } else {
            None
        };
        let (status, body) = send(&router, method, path, body).await?;
        assert_eq!(status, StatusCode::NOT_FOUND, "{path} {body}");
        assert_eq!(body["error"]["code"], json!("BRANCH_NOT_FOUND"), "{path}");
        assert_eq!(
            body["error"]["message"],
            json!("Thread branch was not found or is not accessible."),
            "{path}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn mounted_memory_network_aliases_serve_native_routes() -> TestResult {
    let fx = fixture().await?;
    let router = memory_router(&fx).await?;
    let resource_id = "memory-ma07-network-resource";
    let (status, created) = send(
        &router,
        Method::POST,
        "/api/memory/network/threads?agentId=code-agent",
        Some(json!({"threadId":"memory-ma07-network-thread","resourceId":resource_id,"title":"Network"})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{created}");
    assert_eq!(created["id"], json!("memory-ma07-network-thread"));

    let (status, listed) = send(
        &router,
        Method::GET,
        "/api/memory/network/threads?agentId=code-agent&resourceId=memory-ma07-network-resource",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{listed}");
    assert_eq!(listed["total"], 1, "{listed}");

    let (status, fetched) = send(
        &router,
        Method::GET,
        "/api/memory/network/threads/memory-ma07-network-thread?agentId=code-agent",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{fetched}");
    assert_eq!(fetched["title"], json!("Network"));

    let (status, patched) = send(
        &router,
        Method::PATCH,
        "/api/memory/network/threads/memory-ma07-network-thread?agentId=code-agent",
        Some(json!({"title":"Network updated"})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{patched}");
    assert_eq!(patched["title"], json!("Network updated"));

    let message = json!({
        "id":"memory-ma07-network-message",
        "threadId":"memory-ma07-network-thread",
        "resourceId":resource_id,
        "role":"user",
        "content":{"format":2,"parts":[{"type":"text","text":"network message"}]},
        "createdAt":"2026-01-01T00:00:00Z"
    });
    let (status, saved) = send(
        &router,
        Method::POST,
        "/api/memory/network/save-messages?agentId=code-agent",
        Some(json!({"messages":[message]})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{saved}");

    let (status, messages) = send(
        &router,
        Method::GET,
        "/api/memory/network/threads/memory-ma07-network-thread/messages?agentId=code-agent",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{messages}");
    assert_eq!(
        messages["messages"].as_array().map(Vec::len),
        Some(1),
        "{messages}"
    );

    let (status, deleted) = send(
        &router,
        Method::POST,
        "/api/memory/network/messages/delete?agentId=code-agent",
        Some(json!({"messageIds":["memory-ma07-network-message"]})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{deleted}");

    let (status, deleted_thread) = send(
        &router,
        Method::DELETE,
        "/api/memory/network/threads/memory-ma07-network-thread?agentId=code-agent",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{deleted_thread}");

    let (status, missing) = send(
        &router,
        Method::GET,
        "/api/memory/network/threads/memory-ma07-network-thread?agentId=code-agent",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{missing}");
    Ok(())
}

#[tokio::test]
async fn mounted_memory_lineage_mutations_conflict_with_upstream_messages() -> TestResult {
    let fx = fixture().await?;
    let router = memory_router(&fx).await?;
    let resource_id = "memory-ma07-lineage-resource";
    seed_thread_with_metadata(
        &fx.pool,
        "memory-ma07-lineage-parent",
        resource_id,
        json!({}),
    )
    .await?;
    seed_point(
        &fx.pool,
        "memory-ma07-lineage-point",
        "memory-ma07-lineage-parent",
        resource_id,
    )
    .await?;
    let (status, branched) = send(
        &router,
        Method::POST,
        "/api/memory/threads/memory-ma07-lineage-parent/branch",
        Some(json!({"branchPointMessageId":"memory-ma07-lineage-point"})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{branched}");
    let child_id = branched["thread"]["id"]
        .as_str()
        .ok_or("branch child id")?
        .to_owned();

    let (status, body) = send(
        &router,
        Method::DELETE,
        "/api/memory/threads/memory-ma07-lineage-parent?agentId=code-agent",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"]["code"], json!("BRANCH_MUTATION_CONFLICT"));
    assert_eq!(
        body["error"]["message"],
        json!("A thread with branches cannot be deleted.")
    );

    let (status, body) = send(
        &router,
        Method::POST,
        "/api/memory/threads/memory-ma07-lineage-parent/transfer",
        Some(json!({"resourceId":"memory-ma07-lineage-other"})),
    )
    .await?;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(
        body["error"]["message"],
        json!("A branch lineage member cannot change resources.")
    );

    let (status, body) = send(
        &router,
        Method::POST,
        &format!("/api/memory/threads/{child_id}/transfer"),
        Some(json!({"resourceId":"memory-ma07-lineage-other"})),
    )
    .await?;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(
        body["error"]["message"],
        json!("A branch lineage member cannot change resources.")
    );

    let (status, body) = send(
        &router,
        Method::POST,
        "/api/memory/threads?agentId=code-agent",
        Some(json!({"threadId":"memory-ma07-lineage-parent","resourceId":resource_id})),
    )
    .await?;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(
        body["error"]["message"],
        json!("A thread with the requested ID already exists.")
    );

    let (status, body) = send(
        &router,
        Method::POST,
        "/api/memory/threads?agentId=code-agent",
        Some(json!({"threadId":child_id,"resourceId":resource_id})),
    )
    .await?;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(
        body["error"]["message"],
        json!("A thread with the requested ID already exists.")
    );
    Ok(())
}

#[tokio::test]
async fn mounted_memory_clone_conflicts_when_destination_exists() -> TestResult {
    let fx = fixture().await?;
    let router = memory_router(&fx).await?;
    let resource_id = "memory-ma07-clone-conflict-resource";
    seed_thread_with_metadata(
        &fx.pool,
        "memory-ma07-clone-conflict-source",
        resource_id,
        json!({}),
    )
    .await?;
    seed_thread_with_metadata(
        &fx.pool,
        "memory-ma07-clone-conflict-destination",
        resource_id,
        json!({}),
    )
    .await?;
    let (status, body) = send(
        &router,
        Method::POST,
        "/api/memory/threads/memory-ma07-clone-conflict-source/clone?agentId=code-agent",
        Some(json!({"newThreadId":"memory-ma07-clone-conflict-destination"})),
    )
    .await?;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"]["code"], json!("BRANCH_MUTATION_CONFLICT"));
    assert_eq!(
        body["error"]["message"],
        json!("A thread with the requested ID already exists.")
    );
    Ok(())
}

#[tokio::test]
async fn mounted_memory_branch_inherits_working_memory() -> TestResult {
    let fx = fixture().await?;
    let router = memory_router(&fx).await?;
    let resource_id = "memory-ma07-branch-wm-resource";
    seed_thread_with_metadata(
        &fx.pool,
        "memory-ma07-branch-wm-source",
        resource_id,
        json!({"workingMemory":"remember this","owner":"stored"}),
    )
    .await?;
    seed_point(
        &fx.pool,
        "memory-ma07-branch-wm-point",
        "memory-ma07-branch-wm-source",
        resource_id,
    )
    .await?;
    let (status, body) = send(
        &router,
        Method::POST,
        "/api/memory/threads/memory-ma07-branch-wm-source/branch",
        Some(json!({"branchPointMessageId":"memory-ma07-branch-wm-point"})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body["thread"]["metadata"]["workingMemory"],
        json!("remember this")
    );
    assert!(body["thread"]["metadata"].get("owner").is_none(), "{body}");
    Ok(())
}

#[tokio::test]
async fn mounted_memory_branch_errors_do_not_leak_across_orgs() -> TestResult {
    let fx = fixture().await?;
    let router = memory_router(&fx).await?;
    seed_thread_with_metadata(
        &fx.pool,
        "memory-ma07-foreign-thread",
        "memory-ma07-foreign-resource",
        json!({}),
    )
    .await?;
    sqlx::query(
        "UPDATE scarlett_threads SET org_id='foreign-org', project_id='22222222-2222-2222-2222-222222222222' WHERE id='memory-ma07-foreign-thread'",
    )
    .execute(&fx.pool)
    .await?;

    let (status, body) = send(
        &router,
        Method::GET,
        "/api/memory/threads/memory-ma07-foreign-thread/branches?agentId=code-agent",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert_eq!(
        body["error"]["message"],
        json!("Thread branch was not found or is not accessible.")
    );

    let (status, body) = send(
        &router,
        Method::PATCH,
        "/api/memory/threads/memory-ma07-foreign-thread?agentId=code-agent",
        Some(json!({"title":"Foreign"})),
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");

    let (status, body) = send(
        &router,
        Method::POST,
        "/api/memory/threads?agentId=code-agent",
        Some(json!({"threadId":"memory-ma07-foreign-thread","resourceId":"memory-ma07-foreign-resource"})),
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert_eq!(body, json!({"error":"Thread not found"}));

    let title: String = sqlx::query_scalar(
        "SELECT title FROM scarlett_threads WHERE id='memory-ma07-foreign-thread'",
    )
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(title, "Mounted memory memory-ma07-foreign-thread");
    Ok(())
}

#[tokio::test]
async fn mounted_memory_clone_hides_foreign_destination() -> TestResult {
    let fx = fixture().await?;
    let router = memory_router(&fx).await?;
    let resource_id = "memory-ma07-clone-foreign-resource";
    seed_thread_with_metadata(
        &fx.pool,
        "memory-ma07-clone-foreign-source",
        resource_id,
        json!({}),
    )
    .await?;
    seed_thread_with_metadata(
        &fx.pool,
        "memory-ma07-clone-foreign-destination",
        resource_id,
        json!({}),
    )
    .await?;
    sqlx::query(
        "UPDATE scarlett_threads SET org_id='foreign-org', project_id='22222222-2222-2222-2222-222222222222' WHERE id='memory-ma07-clone-foreign-destination'",
    )
    .execute(&fx.pool)
    .await?;

    let (status, body) = send(
        &router,
        Method::POST,
        "/api/memory/threads/memory-ma07-clone-foreign-source/clone?agentId=code-agent",
        Some(json!({"newThreadId":"memory-ma07-clone-foreign-destination"})),
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert_eq!(body, json!({"error":"Thread not found"}));

    let title: String = sqlx::query_scalar(
        "SELECT title FROM scarlett_threads WHERE id='memory-ma07-clone-foreign-destination'",
    )
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(
        title,
        "Mounted memory memory-ma07-clone-foreign-destination"
    );
    Ok(())
}

#[tokio::test]
async fn mounted_memory_concurrent_duplicate_clone_yields_one_conflict() -> TestResult {
    let fx = fixture().await?;
    let router = memory_router(&fx).await?;
    let resource_id = "memory-ma07-clone-race-resource";
    seed_thread_with_metadata(
        &fx.pool,
        "memory-ma07-clone-race-source",
        resource_id,
        json!({}),
    )
    .await?;
    seed_point(
        &fx.pool,
        "memory-ma07-clone-race-point",
        "memory-ma07-clone-race-source",
        resource_id,
    )
    .await?;

    const GATE_CLASS: i32 = 1_297_304_632;
    const GATE_OBJECT: i32 = 1_111_065_346;
    sqlx::query(
        r#"CREATE OR REPLACE FUNCTION memory_ma07_clone_gate() RETURNS trigger LANGUAGE plpgsql AS $$
        BEGIN
            IF NEW.id = 'memory-ma07-clone-race-destination' THEN
                PERFORM pg_advisory_xact_lock(1297304632, 1111065346);
            END IF;
            RETURN NEW;
        END
        $$"#,
    )
    .execute(&fx.pool)
    .await?;
    sqlx::query("DROP TRIGGER IF EXISTS memory_ma07_clone_gate ON scarlett_threads")
        .execute(&fx.pool)
        .await?;
    sqlx::query(
        "CREATE TRIGGER memory_ma07_clone_gate BEFORE INSERT ON scarlett_threads FOR EACH ROW EXECUTE FUNCTION memory_ma07_clone_gate()",
    )
    .execute(&fx.pool)
    .await?;

    let mut gate = fx.pool.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock($1,$2)")
        .bind(GATE_CLASS)
        .bind(GATE_OBJECT)
        .execute(&mut *gate)
        .await?;

    let clone_request = |router: axum::Router| {
        tokio::spawn(async move {
            send(
                &router,
                Method::POST,
                "/api/memory/threads/memory-ma07-clone-race-source/clone?agentId=code-agent",
                Some(json!({"newThreadId":"memory-ma07-clone-race-destination"})),
            )
            .await
            .map_err(|error| std::io::Error::other(error.to_string()))
        })
    };
    let first = clone_request(router.clone());

    let pool = &fx.pool;
    let wait_for_blocked_inserts = |expected: i64| async move {
        tokio::time::timeout(std::time::Duration::from_secs(15), async move {
            loop {
                let blocked: i64 = sqlx::query_scalar(
                    "SELECT COUNT(*) FROM pg_locks l JOIN pg_stat_activity a ON l.pid=a.pid WHERE l.locktype='advisory' AND NOT l.granted AND l.classid=$1 AND l.objid=$2 AND a.query LIKE '%INSERT INTO scarlett_threads%'",
                )
                .bind(GATE_CLASS)
                .bind(GATE_OBJECT)
                .fetch_one(pool)
                .await?;
                if blocked == expected {
                    break Ok::<(), sqlx::Error>(());
                }
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
        })
        .await
    };
    wait_for_blocked_inserts(1)
        .await
        .map_err(|_| "first clone never reached the insert gate")??;
    let second = clone_request(router);
    wait_for_blocked_inserts(2)
        .await
        .map_err(|_| "second clone never reached the insert gate")??;
    gate.commit().await?;

    let tasks = vec![first, second];
    let mut statuses = Vec::new();
    for task in tasks {
        let (status, body) = task.await??;
        assert!(
            status == StatusCode::OK || status == StatusCode::CONFLICT,
            "{body}"
        );
        statuses.push(status);
    }
    statuses.sort_by_key(|status| status.as_u16());
    assert_eq!(statuses, vec![StatusCode::OK, StatusCode::CONFLICT]);

    let copies: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM scarlett_threads WHERE id='memory-ma07-clone-race-destination'",
    )
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(copies, 1);
    let messages: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM scarlett_messages WHERE thread_id='memory-ma07-clone-race-destination'",
    )
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(messages, 1);
    Ok(())
}

const MEMORY_MA07_GATE_CLASS: i32 = 1_297_304_631;
const MEMORY_MA07_GATE_OBJECT: i32 = 1_111_065_345;

#[tokio::test]
async fn mounted_memory_create_race_preserves_concurrent_server_metadata() -> TestResult {
    let fx = fixture().await?;
    let router = memory_router(&fx).await?;
    let thread_id = "memory-ma07-create-race";
    let resource_id = "memory-ma07-create-race-resource";
    sqlx::query(
        r#"CREATE OR REPLACE FUNCTION memory_ma07_create_gate() RETURNS trigger LANGUAGE plpgsql AS $$
        BEGIN
            IF NEW.id = 'memory-ma07-create-race' THEN
                PERFORM pg_advisory_xact_lock(1297304631, 1111065345);
            END IF;
            RETURN NEW;
        END
        $$"#,
    )
    .execute(&fx.pool)
    .await?;
    sqlx::query("DROP TRIGGER IF EXISTS memory_ma07_create_gate ON scarlett_threads")
        .execute(&fx.pool)
        .await?;
    sqlx::query(
        "CREATE TRIGGER memory_ma07_create_gate BEFORE INSERT ON scarlett_threads FOR EACH ROW EXECUTE FUNCTION memory_ma07_create_gate()",
    )
    .execute(&fx.pool)
    .await?;

    let mut gate = fx.pool.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock($1,$2)")
        .bind(MEMORY_MA07_GATE_CLASS)
        .bind(MEMORY_MA07_GATE_OBJECT)
        .execute(&mut *gate)
        .await?;

    let racing = {
        let router = router.clone();
        tokio::spawn(async move {
            send(
                &router,
                Method::POST,
                "/api/memory/threads?agentId=code-agent",
                Some(json!({"threadId":"memory-ma07-create-race","resourceId":"memory-ma07-create-race-resource"})),
            )
            .await
            .map_err(|error| std::io::Error::other(error.to_string()))
        })
    };

    tokio::time::timeout(std::time::Duration::from_secs(15), async {
        loop {
            let blocked: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT 1 FROM pg_locks l JOIN pg_stat_activity a ON l.pid=a.pid WHERE l.locktype='advisory' AND NOT l.granted AND l.classid=$1 AND l.objid=$2 AND a.query LIKE '%INSERT INTO scarlett_threads%')",
            )
            .bind(MEMORY_MA07_GATE_CLASS)
            .bind(MEMORY_MA07_GATE_OBJECT)
            .fetch_one(&fx.pool)
            .await?;
            if blocked {
                break Ok::<(), sqlx::Error>(());
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .map_err(|_| "racing create never reached the insert gate")??;

    sqlx::query(
        r#"INSERT INTO scarlett_threads (id,"resourceId",title,metadata,"createdAt","createdAtZ","updatedAt","updatedAtZ",org_id,project_id)
           VALUES ($1,$2,$3,$4,NOW(),NOW(),NOW(),NOW(),$5,$6::uuid)"#,
    )
    .bind(thread_id)
    .bind(resource_id)
    .bind("Competing controller write")
    .bind(json!({"permissionRules":{"admin":true},"owner":"controller"}))
    .bind(MEMORY_TEST_ORG)
    .bind(MEMORY_TEST_PROJECT)
    .execute(&mut *gate)
    .await?;
    gate.commit().await?;

    let (status, body) = racing.await??;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body["metadata"]["permissionRules"],
        json!({"admin":true}),
        "{body}"
    );
    Ok(())
}
