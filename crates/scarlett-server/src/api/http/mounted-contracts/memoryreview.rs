use super::*;

async fn seed_thread(pool: &sqlx::PgPool, id: &str, resource_id: &str) -> TestResult {
    sqlx::query(
        r#"INSERT INTO scarlett_threads (id, "resourceId", title, metadata, "createdAt", "updatedAt", "createdAtZ", "updatedAtZ")
           VALUES ($1, $2, $3, '{}'::jsonb, '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')"#,
    )
    .bind(id)
    .bind(resource_id)
    .bind(format!("Mounted memory {id}"))
    .execute(pool)
    .await?;
    Ok(())
}

async fn seed_message(
    pool: &sqlx::PgPool,
    id: &str,
    thread_id: &str,
    resource_id: &str,
    created_at: &str,
) -> TestResult {
    let content = json!({"format": 2, "parts": [{"type": "text", "text": id}]});
    sqlx::query(
        r#"INSERT INTO scarlett_messages (id, thread_id, content, role, type, "createdAt", "createdAtZ", "resourceId")
           VALUES ($1, $2, $3, 'user', 'v2', $4::timestamptz, $4::timestamptz, $5)"#,
    )
    .bind(id)
    .bind(thread_id)
    .bind(content.to_string())
    .bind(created_at)
    .bind(resource_id)
    .execute(pool)
    .await?;
    Ok(())
}

async fn seed_observation(
    pool: &sqlx::PgPool,
    id: &str,
    thread_id: &str,
    resource_id: &str,
) -> TestResult {
    sqlx::query(
        r#"INSERT INTO scarlett_observational_memory
           (id, "lookupKey", scope, "resourceId", "threadId", "activeObservations", "activeObservationsPendingUpdate",
            "originType", config, "generationCount", "pendingMessageTokens", "totalTokensObserved",
            "observationTokenCount", "isObserving", "isReflecting", "isBufferingObservation",
            "isBufferingReflection", "lastBufferedAtTokens", "createdAt", "updatedAt")
           VALUES ($1, $2, 'thread', $3, $4, $5, '{}', 'observation', '{}', 2, 7, 31, 12,
                   false, false, false, false, 0, NOW(), NOW())"#,
    )
    .bind(id)
    .bind(format!("thread:{thread_id}"))
    .bind(resource_id)
    .bind(thread_id)
    .bind(format!("Durable observation for {thread_id}"))
    .execute(pool)
    .await?;
    Ok(())
}

/// The live router must serve memory routes without any test-injected
/// principal: the production loopback principal resolves the local org's
/// project from `projects` (contract's loopback-principal clause).
#[tokio::test]
async fn mounted_memory_production_router_resolves_loopback_principal() -> TestResult {
    let fx = fixture().await?;
    let project = "33333333-3333-3333-3333-333333333333";
    sqlx::query(
        r#"INSERT INTO projects (id, org_id, created_by, name, created_at, updated_at)
           VALUES ($1, 'local', 'local', 'Memory loopback fixture', now(), now())"#,
    )
    .bind(uuid::Uuid::parse_str(project)?)
    .execute(&fx.pool)
    .await?;
    // `router_for` is the production app: no MemoryPrincipal extension, no
    // fixture-scoping middleware. Seed rows directly in the resolved scope.
    let router = router_for(&fx).await?;
    sqlx::query(
        r#"INSERT INTO scarlett_threads (id, "resourceId", title, metadata, "createdAt", "updatedAt", "createdAtZ", "updatedAtZ", org_id, project_id)
           VALUES ('memory-loopback-thread', 'memory-loopback-resource', 'Loopback', '{}'::jsonb,
                   '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z', 'local', $1)"#,
    )
    .bind(uuid::Uuid::parse_str(project)?)
    .execute(&fx.pool)
    .await?;
    let (status, _, bytes) = raw_project(
        &router,
        Method::GET,
        "/api/memory/threads/memory-loopback-thread?agentId=code-agent",
        Some(project),
        None,
    )
    .await?;
    let body: Value = serde_json::from_slice(&bytes)?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["id"], json!("memory-loopback-thread"));
    Ok(())
}

/// agentId is required on messages/delete and update-working-memory; the
/// dispatcher gates by exact route, not by path suffix (contract 20/21).
#[tokio::test]
async fn mounted_memory_mutations_require_agent_id_per_route() -> TestResult {
    let fx = fixture().await?;
    let router = memory_router(&fx).await?;
    let resource_id = "memory-agent-gate-resource";
    seed_thread(&fx.pool, "memory-agent-gate-thread", resource_id).await?;
    seed_message(
        &fx.pool,
        "memory-agent-gate-message",
        "memory-agent-gate-thread",
        resource_id,
        "2026-01-01T00:00:00Z",
    )
    .await?;
    let (status, body) = send(
        &router,
        Method::POST,
        "/api/memory/messages/delete",
        Some(json!({"messageIds":["memory-agent-gate-message"]})),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    let (status, body) = send(
        &router,
        Method::POST,
        "/api/memory/threads/memory-agent-gate-thread/working-memory",
        Some(json!({"workingMemory":"note"})),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    // A sibling route whose suffix merely resembles a gated route must not be
    // treated as agent-optional.
    let (status, body) = send(
        &router,
        Method::POST,
        "/api/memory/threads/memory-agent-gate-thread/clone",
        Some(json!({})),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    // ... while branch stays agent-optional (contract 15).
    let (status, body) = send(
        &router,
        Method::POST,
        "/api/memory/threads/memory-agent-gate-thread/branch",
        Some(json!({"branchPointMessageId":"memory-agent-gate-message"})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    Ok(())
}

/// Two concurrent branches from one source serialize on the source row lock:
/// the loser reads the winner's committed child instead of branching off a
/// stale pre-lock snapshot, and a colliding child id is a conflict.
#[tokio::test]
async fn mounted_memory_concurrent_branches_share_one_locked_read() -> TestResult {
    let fx = fixture().await?;
    let router = memory_router(&fx).await?;
    let resource_id = "memory-concurrent-branch-resource";
    seed_thread(&fx.pool, "memory-concurrent-branch-source", resource_id).await?;
    seed_message(
        &fx.pool,
        "memory-concurrent-branch-m1",
        "memory-concurrent-branch-source",
        resource_id,
        "2026-01-01T00:00:00Z",
    )
    .await?;
    seed_message(
        &fx.pool,
        "memory-concurrent-branch-m2",
        "memory-concurrent-branch-source",
        resource_id,
        "2026-01-01T00:01:00Z",
    )
    .await?;
    let first = send(
        &router,
        Method::POST,
        "/api/memory/threads/memory-concurrent-branch-source/branch?agentId=code-agent",
        Some(json!({"branchPointMessageId":"memory-concurrent-branch-m1"})),
    );
    let second = send(
        &router,
        Method::POST,
        "/api/memory/threads/memory-concurrent-branch-source/branch?agentId=code-agent",
        Some(json!({"branchPointMessageId":"memory-concurrent-branch-m2"})),
    );
    let (first, second) = tokio::join!(first, second);
    let (first_status, first_body) = first?;
    let (second_status, second_body) = second?;
    // Upstream allows several children per source (contract 15 binds the same
    // handler and only conflicts on child-id collision), so both may succeed;
    // what must never happen is a 5xx or a corrupt lineage from racing reads.
    for (status, body) in [(&first_status, &first_body), (&second_status, &second_body)] {
        assert!(
            status.is_success() || *status == StatusCode::CONFLICT,
            "status={status} body={body}"
        );
        if status.is_success() {
            assert_eq!(
                body["branch"]["parentThreadId"],
                json!("memory-concurrent-branch-source"),
                "{body}"
            );
        }
    }
    let children: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM scarlett_threads WHERE "parentThreadId"='memory-concurrent-branch-source'"#,
    )
    .fetch_one(&fx.pool)
    .await?;
    let successes = [first_status, second_status]
        .iter()
        .filter(|status| status.is_success())
        .count() as i64;
    assert_eq!(
        children, successes,
        "every committed branch has a column-backed row"
    );
    for child in [first_body, second_body] {
        let Some(child_id) = child["thread"]["id"].as_str() else {
            continue;
        };
        let (status, history) = send(
            &router,
            Method::GET,
            &format!("/api/memory/threads/{child_id}/branch-history?agentId=code-agent"),
            None,
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{history}");
        assert_eq!(
            history["history"].as_array().map(Vec::len),
            Some(2),
            "{history}"
        );
    }
    Ok(())
}

/// Clone without options includes the observational-memory snapshot; only an
/// explicit `includeObservationalMemory:false` opts out (contract 14).
#[tokio::test]
async fn mounted_memory_clone_defaults_to_including_observational_memory() -> TestResult {
    let fx = fixture().await?;
    let router = memory_router(&fx).await?;
    let resource_id = "memory-clone-om-resource";
    seed_thread(&fx.pool, "memory-clone-om-source", resource_id).await?;
    seed_message(
        &fx.pool,
        "memory-clone-om-message",
        "memory-clone-om-source",
        resource_id,
        "2026-01-01T00:00:00Z",
    )
    .await?;
    seed_observation(
        &fx.pool,
        "memory-clone-om-record",
        "memory-clone-om-source",
        resource_id,
    )
    .await?;
    let (status, body) = send(
        &router,
        Method::POST,
        "/api/memory/threads/memory-clone-om-source/clone?agentId=code-agent",
        Some(json!({"newThreadId":"memory-clone-om-default"})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let cloned: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM scarlett_observational_memory WHERE "threadId"='memory-clone-om-default' AND scope='thread'"#,
    )
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(cloned, 1, "default clone carries the OM snapshot");
    let (status, body) = send(
        &router,
        Method::POST,
        "/api/memory/threads/memory-clone-om-source/clone?agentId=code-agent",
        Some(json!({"newThreadId":"memory-clone-om-opt-out","options":{"includeObservationalMemory":false}})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let cloned: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM scarlett_observational_memory WHERE "threadId"='memory-clone-om-opt-out' AND scope='thread'"#,
    )
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(cloned, 0, "explicit false still opts out");
    Ok(())
}

/// Branch lineage round-trips through the 0200 columns: list_branches, parent
/// and branch-history read the columns, not metadata JSON keys.
#[tokio::test]
async fn mounted_memory_branch_columns_drive_lineage_reads() -> TestResult {
    let fx = fixture().await?;
    let router = memory_router(&fx).await?;
    let resource_id = "memory-branch-columns-resource";
    seed_thread(&fx.pool, "memory-branch-columns-source", resource_id).await?;
    seed_message(
        &fx.pool,
        "memory-branch-columns-m1",
        "memory-branch-columns-source",
        resource_id,
        "2026-01-01T00:00:00Z",
    )
    .await?;
    seed_message(
        &fx.pool,
        "memory-branch-columns-m2",
        "memory-branch-columns-source",
        resource_id,
        "2026-01-01T00:01:00Z",
    )
    .await?;
    let (status, body) = send(
        &router,
        Method::POST,
        "/api/memory/threads/memory-branch-columns-source/branch?agentId=code-agent",
        Some(json!({"branchPointMessageId":"memory-branch-columns-m1","metadata":{"owner":"mounted"}})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let child = body["thread"]["id"].as_str().expect("child id").to_owned();
    assert_eq!(
        body["branch"]["parentThreadId"],
        json!("memory-branch-columns-source")
    );
    assert_eq!(
        body["branch"]["branchPointMessageId"],
        json!("memory-branch-columns-m1")
    );
    assert!(body["branch"]["branchPointCreatedAt"].is_string(), "{body}");
    assert!(body["branch"]["branchCreatedAt"].is_string(), "{body}");
    // No lineage in metadata: the columns are the only source of truth.
    assert!(
        body["thread"]["metadata"]
            .get("__scarlett_thread_branch")
            .is_none(),
        "{body}"
    );
    assert_eq!(body["thread"]["metadata"]["owner"], json!("mounted"));
    let columns: (Option<String>, Option<String>, Option<chrono::DateTime<chrono::Utc>>, Option<chrono::DateTime<chrono::Utc>>) =
        sqlx::query_as(
            r#"SELECT "parentThreadId", "branchPointMessageId", "branchPointCreatedAt", "branchCreatedAt"
               FROM scarlett_threads WHERE id=$1"#,
        )
        .bind(&child)
        .fetch_one(&fx.pool)
        .await?;
    assert_eq!(columns.0.as_deref(), Some("memory-branch-columns-source"));
    assert_eq!(columns.1.as_deref(), Some("memory-branch-columns-m1"));
    assert!(columns.2.is_some() && columns.3.is_some());
    let (status, listed) = send(
        &router,
        Method::GET,
        "/api/memory/threads/memory-branch-columns-source/branches?agentId=code-agent",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{listed}");
    assert_eq!(listed["total"], 1, "{listed}");
    assert_eq!(listed["branches"][0]["thread"]["id"], json!(child));
    assert_eq!(
        listed["branches"][0]["branch"]["branchPointMessageId"],
        json!("memory-branch-columns-m1")
    );
    let (status, parent) = send(
        &router,
        Method::GET,
        &format!("/api/memory/threads/{child}/parent?agentId=code-agent"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{parent}");
    assert_eq!(parent["id"], json!("memory-branch-columns-source"));
    let (status, history) = send(
        &router,
        Method::GET,
        &format!("/api/memory/threads/{child}/branch-history?agentId=code-agent"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{history}");
    assert_eq!(
        history["history"].as_array().map(Vec::len),
        Some(2),
        "{history}"
    );
    assert_eq!(history["history"][0]["branch"], Value::Null);
    assert_eq!(
        history["history"][1]["branch"]["parentThreadId"],
        json!("memory-branch-columns-source")
    );
    // Deleting the legacy metadata keys changes nothing: reads are column-based.
    sqlx::query(
        r#"UPDATE scarlett_threads SET metadata = metadata - '__scarlett_thread_branch' - '__scarlett_thread_branch_parent' - '__scarlett_thread_branch_state' WHERE id=$1"#,
    )
    .bind(&child)
    .execute(&fx.pool)
    .await?;
    let (status, parent) = send(
        &router,
        Method::GET,
        &format!("/api/memory/threads/{child}/parent?agentId=code-agent"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{parent}");
    assert_eq!(parent["id"], json!("memory-branch-columns-source"));
    Ok(())
}

#[tokio::test]
async fn mounted_memory_branch_mutations_preserve_prefix_and_clone_reachable_history() -> TestResult
{
    let fx = fixture().await?;
    let router = memory_router(&fx).await?;
    let resource_id = "memory-branch-safety-resource";
    let parent_id = "memory-branch-safety-parent";
    seed_thread(&fx.pool, parent_id, resource_id).await?;
    for (id, created_at) in [
        ("memory-branch-safety-point", "2026-01-01T00:00:00Z"),
        ("memory-branch-safety-tail", "2026-01-01T00:02:00Z"),
    ] {
        seed_message(&fx.pool, id, parent_id, resource_id, created_at).await?;
    }
    let (status, branch) = send(
        &router,
        Method::POST,
        &format!("/api/memory/threads/{parent_id}/branch"),
        Some(json!({"branchPointMessageId":"memory-branch-safety-point"})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{branch}");
    let child_id = branch["thread"]["id"]
        .as_str()
        .ok_or("missing child id")?
        .to_owned();
    let reply = json!({
        "id":"memory-branch-safety-reply",
        "threadId":child_id,
        "resourceId":resource_id,
        "role":"user",
        "content":{"format":2,"parts":[{"type":"text","text":"child reply"}]},
        "createdAt":"2026-01-01T00:03:00Z"
    });
    let (status, saved) = send(
        &router,
        Method::POST,
        "/api/memory/save-messages?agentId=code-agent",
        Some(json!({"messages":[reply]})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{saved}");
    let allowed_tail_update = json!({
        "id":"memory-branch-safety-tail",
        "threadId":parent_id,
        "resourceId":resource_id,
        "role":"user",
        "content":{"format":2,"parts":[{"type":"text","text":"allowed tail update"}]},
        "createdAt":"2026-01-01T00:02:00Z"
    });
    let (status, saved) = send(
        &router,
        Method::POST,
        "/api/memory/save-messages?agentId=code-agent",
        Some(json!({"messages":[allowed_tail_update]})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{saved}");
    let clone_id = "memory-branch-safety-clone";
    let (status, cloned) = send(
        &router,
        Method::POST,
        &format!("/api/memory/threads/{child_id}/clone?agentId=code-agent"),
        Some(json!({"newThreadId":clone_id})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{cloned}");
    let messages = cloned["clonedMessages"]
        .as_array()
        .ok_or("missing cloned messages")?;
    assert_eq!(messages.len(), 2, "{cloned}");
    assert_eq!(
        messages[0]["content"]["parts"][0]["text"],
        json!("memory-branch-safety-point")
    );
    assert_eq!(
        messages[1]["content"]["parts"][0]["text"],
        json!("child reply")
    );
    assert_ne!(messages[0]["id"], json!("memory-branch-safety-point"));
    assert_ne!(messages[1]["id"], json!("memory-branch-safety-reply"));
    let prefix_rewrite = json!({
        "id":"memory-branch-safety-point",
        "threadId":parent_id,
        "resourceId":resource_id,
        "role":"user",
        "content":{"format":2,"parts":[{"type":"text","text":"rewritten"}]},
        "createdAt":"2026-01-01T00:00:00Z"
    });
    let (status, conflict) = send(
        &router,
        Method::POST,
        "/api/memory/save-messages?agentId=code-agent",
        Some(json!({"messages":[prefix_rewrite]})),
    )
    .await?;
    assert_eq!(status, StatusCode::CONFLICT, "{conflict}");
    let (status, conflict) = send(
        &router,
        Method::POST,
        "/api/memory/messages/delete?agentId=code-agent",
        Some(json!({"messageIds":["memory-branch-safety-point"]})),
    )
    .await?;
    assert_eq!(status, StatusCode::CONFLICT, "{conflict}");
    let (status, conflict) = send(
        &router,
        Method::DELETE,
        &format!("/api/memory/threads/{parent_id}?agentId=code-agent"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::CONFLICT, "{conflict}");
    for thread_id in [parent_id, child_id.as_str()] {
        let (status, conflict) = send(
            &router,
            Method::POST,
            &format!("/api/memory/threads/{thread_id}/transfer"),
            Some(json!({"resourceId":"memory-branch-safety-other"})),
        )
        .await?;
        assert_eq!(status, StatusCode::CONFLICT, "{conflict}");
    }
    let before: String =
        sqlx::query_scalar(r#"SELECT "updatedAtZ"::text FROM scarlett_threads WHERE id=$1"#)
            .bind(&child_id)
            .fetch_one(&fx.pool)
            .await?;
    let (status, unchanged) = send(
        &router,
        Method::POST,
        &format!("/api/memory/threads/{child_id}/transfer"),
        Some(json!({"resourceId":resource_id})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{unchanged}");
    let after: String =
        sqlx::query_scalar(r#"SELECT "updatedAtZ"::text FROM scarlett_threads WHERE id=$1"#)
            .bind(&child_id)
            .fetch_one(&fx.pool)
            .await?;
    assert_eq!(after, before);
    let (status, deleted) = send(
        &router,
        Method::DELETE,
        &format!("/api/memory/threads/{child_id}?agentId=code-agent"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{deleted}");
    let remaining: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM scarlett_messages WHERE thread_id=$1")
            .bind(&child_id)
            .fetch_one(&fx.pool)
            .await?;
    assert_eq!(remaining, 0);
    let stored: String = sqlx::query_scalar(
        "SELECT content::text FROM scarlett_messages WHERE id='memory-branch-safety-point'",
    )
    .fetch_one(&fx.pool)
    .await?;
    assert!(stored.contains("memory-branch-safety-point"), "{stored}");
    Ok(())
}
