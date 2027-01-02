use super::*;

const DEFAULT_TEMPLATE: &str = "# User Information\n- **First Name**: \n- **Last Name**: \n- **Location**: \n- **Occupation**: \n- **Interests**: \n- **Goals**: \n- **Events**: \n- **Facts**: \n- **Projects**:";

const RESOURCE_MEMORY_CONFIG: &str = "memoryConfig=%7B%22workingMemory%22%3A%7B%22enabled%22%3Atrue%2C%22scope%22%3A%22resource%22%7D%7D";
const THREAD_MEMORY_CONFIG: &str = "memoryConfig=%7B%22workingMemory%22%3A%7B%22enabled%22%3Atrue%2C%22scope%22%3A%22thread%22%7D%7D";

async fn seed_thread(pool: &sqlx::PgPool, id: &str, resource_id: &str) -> TestResult {
    sqlx::query(
        r#"INSERT INTO scarlett_threads
            (id, "resourceId", title, metadata, "createdAt", "updatedAt", "createdAtZ", "updatedAtZ")
           VALUES ($1, $2, $1, '{}'::jsonb, NOW(), NOW(), NOW(), NOW())"#,
    )
    .bind(id)
    .bind(resource_id)
    .execute(pool)
    .await?;
    Ok(())
}

#[tokio::test]
async fn mounted_working_memory_update_persists_to_selected_scope_and_reports_memory_availability()
-> TestResult {
    let fx = fixture().await?;
    let router = memory_router(&fx).await?;
    seed_thread(&fx.pool, "wm-mounted-thread-a", "wm-mounted-resource").await?;
    seed_thread(&fx.pool, "wm-mounted-thread-b", "wm-mounted-resource").await?;

    for (thread_id, content) in [
        ("wm-mounted-thread-a", "# Profile\n- Favorite color: blue"),
        ("wm-mounted-thread-b", "# Profile\n- Favorite color: green"),
    ] {
        let path = format!("/api/memory/threads/{thread_id}/working-memory?agentId=code-agent");
        let (status, updated) = send(
            &router,
            Method::POST,
            &path,
            Some(json!({"workingMemory":content,"memoryConfig":{"workingMemory":{"enabled":true,"scope":"resource"}}})),
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{updated}");
        assert_eq!(updated, json!({"success":true}));
        let stored = sqlx::query_scalar::<_, Option<String>>(
            r#"SELECT "workingMemory" FROM scarlett_resources WHERE id = $1"#,
        )
        .bind("wm-mounted-resource")
        .fetch_one(&fx.pool)
        .await?;
        assert_eq!(stored.as_deref(), Some(content));
    }

    let thread_content = "# Personal notes\n- Works in the mornings";
    let thread_path = "/api/memory/threads/wm-mounted-thread-a/working-memory?agentId=code-agent";
    let (status, updated) = send(
        &router,
        Method::POST,
        thread_path,
        Some(json!({
            "workingMemory": thread_content,
            "memoryConfig": {"workingMemory": {"enabled": true, "scope": "thread"}}
        })),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{updated}");
    assert_eq!(updated, json!({"success":true}));
    let stored = sqlx::query_scalar::<_, Option<String>>(
        r#"SELECT metadata ->> 'workingMemory' FROM scarlett_threads WHERE id = $1"#,
    )
    .bind("wm-mounted-thread-a")
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(stored.as_deref(), Some(thread_content));

    let (status, config) = send(
        &router,
        Method::GET,
        "/api/memory/config?agentId=code-agent",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{config}");
    assert_eq!(config, json!({"config":null}));

    let (status, memory_status) = send(
        &router,
        Method::GET,
        "/api/memory/status?agentId=code-agent",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{memory_status}");
    assert_eq!(memory_status["result"], true);
    Ok(())
}

#[tokio::test]
async fn mounted_working_memory_reads_resource_and_thread_scopes_from_persisted_state() -> TestResult
{
    let fx = fixture().await?;
    let router = memory_router(&fx).await?;
    seed_thread(
        &fx.pool,
        "wm-mounted-read-thread-a",
        "wm-mounted-read-resource",
    )
    .await?;
    seed_thread(
        &fx.pool,
        "wm-mounted-read-thread-b",
        "wm-mounted-read-resource",
    )
    .await?;
    sqlx::query(
        r#"INSERT INTO scarlett_resources
            (id, "workingMemory", metadata, "createdAt", "updatedAt", "createdAtZ", "updatedAtZ")
           VALUES ($1, $2, '{}'::jsonb, NOW(), NOW(), NOW(), NOW())"#,
    )
    .bind("wm-mounted-read-resource")
    .bind("# Profile\n- Favorite color: green")
    .execute(&fx.pool)
    .await?;
    sqlx::query(
        r#"UPDATE scarlett_threads SET metadata = jsonb_build_object('workingMemory', $1::text) WHERE id = $2"#,
    )
    .bind("# Personal notes\n- Works in the mornings")
    .bind("wm-mounted-read-thread-a")
    .execute(&fx.pool)
    .await?;

    let resource_path = format!(
        "/api/memory/working-memory?agentId=code-agent&resourceId=wm-mounted-read-resource&{RESOURCE_MEMORY_CONFIG}"
    );
    let (status, resource) = send(&router, Method::GET, &resource_path, None).await?;
    assert_eq!(status, StatusCode::OK, "{resource}");
    assert_eq!(
        resource,
        json!({
            "workingMemory":"# Profile\n- Favorite color: green",
            "source":"resource",
            "workingMemoryTemplate":{"format":"markdown","content":DEFAULT_TEMPLATE},
            "threadExists":false
        })
    );

    let thread_scoped_path = format!(
        "/api/memory/threads/wm-mounted-read-thread-a/working-memory?agentId=code-agent&resourceId=wm-mounted-read-resource&{THREAD_MEMORY_CONFIG}"
    );
    let (status, thread_scoped) = send(&router, Method::GET, &thread_scoped_path, None).await?;
    assert_eq!(status, StatusCode::OK, "{thread_scoped}");
    assert_eq!(
        thread_scoped,
        json!({
            "workingMemory":"# Personal notes\n- Works in the mornings",
            "source":"thread",
            "workingMemoryTemplate":{"format":"markdown","content":DEFAULT_TEMPLATE},
            "threadExists":true
        })
    );

    let empty_thread_path = format!(
        "/api/memory/threads/wm-mounted-read-thread-b/working-memory?agentId=code-agent&resourceId=wm-mounted-read-resource&{THREAD_MEMORY_CONFIG}"
    );
    let (status, empty_thread) = send(&router, Method::GET, &empty_thread_path, None).await?;
    assert_eq!(status, StatusCode::OK, "{empty_thread}");
    assert_eq!(empty_thread["workingMemory"], Value::Null);
    assert_eq!(empty_thread["source"], "thread");
    assert_eq!(empty_thread["threadExists"], true);
    Ok(())
}

#[tokio::test]
async fn mounted_working_memory_query_honors_thread_id_and_checks_resource_owner() -> TestResult {
    let fx = fixture().await?;
    let router = memory_router(&fx).await?;
    seed_thread(&fx.pool, "wm-query-thread", "wm-query-resource").await?;
    let update = send(
        &router,
        Method::POST,
        "/api/memory/threads/wm-query-thread/working-memory?agentId=code-agent",
        Some(json!({
            "workingMemory":"query thread memory",
            "memoryConfig":{"workingMemory":{"enabled":true,"scope":"thread"}}
        })),
    )
    .await?;
    assert_eq!(update.0, StatusCode::OK, "{}", update.1);

    let path = format!(
        "/api/memory/working-memory?agentId=code-agent&threadId=wm-query-thread&resourceId=wm-query-resource&{THREAD_MEMORY_CONFIG}"
    );
    let (status, body) = send(&router, Method::GET, &path, None).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["workingMemory"], "query thread memory");
    assert_eq!(body["source"], "thread");

    let wrong_owner = format!(
        "/api/memory/working-memory?agentId=code-agent&threadId=wm-query-thread&resourceId=other-resource&{THREAD_MEMORY_CONFIG}"
    );
    let (status, body) = send(&router, Method::GET, &wrong_owner, None).await?;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    Ok(())
}
