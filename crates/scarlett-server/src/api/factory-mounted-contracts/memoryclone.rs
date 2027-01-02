use super::*;

const SOURCE_THREAD: &str = "mounted-memoryclone-source";
const CLONE_THREAD: &str = "mounted-memoryclone-copy";

async fn seed_thread(
    pool: &sqlx::PgPool,
    id: &str,
    resource_id: &str,
    title: &str,
    metadata: Value,
) -> TestResult {
    sqlx::query(
        r#"INSERT INTO scarlett_threads (id, "resourceId", title, metadata, "createdAt", "updatedAt", "createdAtZ", "updatedAtZ")
           VALUES ($1, $2, $3, $4, $5::timestamptz AT TIME ZONE 'UTC', $5::timestamptz AT TIME ZONE 'UTC', $5::timestamptz, $5::timestamptz)"#,
    )
    .bind(id)
    .bind(resource_id)
    .bind(title)
    .bind(metadata)
    .bind("2026-03-01T00:00:00.000Z")
    .execute(pool)
    .await?;
    Ok(())
}

async fn seed_message(
    pool: &sqlx::PgPool,
    id: &str,
    thread_id: &str,
    resource_id: &str,
    role: &str,
    text: &str,
    created_at: &str,
) -> TestResult {
    let content = json!({"format":2,"parts":[{"type":"text","text":text}]}).to_string();
    sqlx::query(
        r#"INSERT INTO scarlett_messages (id, thread_id, content, role, type, "createdAt", "createdAtZ", "resourceId")
           VALUES ($1, $2, $3, $4, 'v2', $5::timestamptz AT TIME ZONE 'UTC', $5::timestamptz, $6)"#,
    )
    .bind(id)
    .bind(thread_id)
    .bind(content)
    .bind(role)
    .bind(created_at)
    .bind(resource_id)
    .execute(pool)
    .await?;
    Ok(())
}

#[tokio::test]
async fn mounted_memory_thread_clone_copies_history_with_new_ids_without_mutating_source()
-> TestResult {
    let fx = fixture().await?;
    let router = memory_router(&fx).await?;
    seed_thread(
        &fx.pool,
        SOURCE_THREAD,
        "local",
        "Original conversation",
        json!({"origin":"seed"}),
    )
    .await?;
    seed_message(
        &fx.pool,
        "mounted-memoryclone-user",
        SOURCE_THREAD,
        "local",
        "user",
        "Question from the source",
        "2026-03-01T00:00:01.000Z",
    )
    .await?;
    seed_message(
        &fx.pool,
        "mounted-memoryclone-assistant",
        SOURCE_THREAD,
        "local",
        "assistant",
        "Answer from the source",
        "2026-03-01T00:00:02.000Z",
    )
    .await?;

    let (status, cloned) = send(
        &router,
        Method::POST,
        "/api/memory/threads/mounted-memoryclone-source/clone?agentId=code-agent",
        Some(json!({
            "newThreadId": CLONE_THREAD,
            "title": "Copied conversation",
            "metadata": {"origin":"mounted-clone"}
        })),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{cloned}");
    assert_eq!(cloned["thread"]["id"], CLONE_THREAD);
    assert_eq!(cloned["thread"]["resourceId"], "local");
    assert_eq!(cloned["thread"]["title"], "Copied conversation");
    assert_eq!(cloned["thread"]["metadata"]["origin"], "mounted-clone");
    assert_eq!(
        cloned["thread"]["metadata"]["clone"]["sourceThreadId"],
        SOURCE_THREAD
    );
    assert_eq!(
        cloned["thread"]["metadata"]["clone"]["lastMessageId"],
        "mounted-memoryclone-assistant"
    );
    assert_eq!(cloned["clonedMessages"].as_array().map(Vec::len), Some(2));
    assert_eq!(
        cloned["clonedMessages"][0]["content"]["parts"][0]["text"],
        "Question from the source"
    );
    assert_eq!(cloned["clonedMessages"][0]["role"], "user");
    assert_eq!(cloned["clonedMessages"][0]["threadId"], CLONE_THREAD);
    assert_eq!(cloned["clonedMessages"][0]["resourceId"], "local");
    assert_eq!(
        cloned["clonedMessages"][1]["content"]["parts"][0]["text"],
        "Answer from the source"
    );
    assert_eq!(cloned["clonedMessages"][1]["role"], "assistant");
    assert_eq!(cloned["clonedMessages"][1]["threadId"], CLONE_THREAD);
    assert_eq!(cloned["clonedMessages"][1]["resourceId"], "local");

    let (status, repeated) = send(
        &router,
        Method::POST,
        "/api/memory/threads/mounted-memoryclone-source/clone?agentId=code-agent",
        Some(json!({"newThreadId": CLONE_THREAD})),
    )
    .await?;
    assert!(!status.is_success(), "{repeated}");
    let rows: (i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM scarlett_threads), (SELECT count(*) FROM scarlett_messages)",
    )
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(
        rows,
        (2, 4),
        "a repeat with newThreadId makes no second copy"
    );

    let (status, source_history) = send(
        &router,
        Method::GET,
        "/api/memory/threads/mounted-memoryclone-source/messages?resourceId=local",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{source_history}");
    assert_eq!(source_history["total"], 2);
    assert_eq!(
        source_history["messages"][0]["id"],
        "mounted-memoryclone-user"
    );
    assert_eq!(source_history["messages"][0]["threadId"], SOURCE_THREAD);
    assert_eq!(source_history["messages"][0]["resourceId"], "local");
    assert_eq!(
        source_history["messages"][0]["content"]["parts"][0]["text"],
        "Question from the source"
    );
    assert_eq!(
        source_history["messages"][1]["id"],
        "mounted-memoryclone-assistant"
    );
    assert_eq!(
        source_history["messages"][1]["content"]["parts"][0]["text"],
        "Answer from the source"
    );

    let (status, clone_history) = send(
        &router,
        Method::GET,
        "/api/memory/threads/mounted-memoryclone-copy/messages?resourceId=local",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{clone_history}");
    assert_eq!(clone_history["total"], 2);
    assert_ne!(
        clone_history["messages"][0]["id"],
        "mounted-memoryclone-user"
    );
    assert_eq!(clone_history["messages"][0]["threadId"], CLONE_THREAD);
    assert_eq!(clone_history["messages"][0]["resourceId"], "local");
    assert_eq!(clone_history["messages"][0]["role"], "user");
    assert_eq!(
        clone_history["messages"][0]["content"]["parts"][0]["text"],
        "Question from the source"
    );
    assert_ne!(
        clone_history["messages"][1]["id"],
        "mounted-memoryclone-assistant"
    );
    assert_eq!(clone_history["messages"][1]["threadId"], CLONE_THREAD);
    assert_eq!(clone_history["messages"][1]["resourceId"], "local");
    assert_eq!(clone_history["messages"][1]["role"], "assistant");
    assert_eq!(
        clone_history["messages"][1]["content"]["parts"][0]["text"],
        "Answer from the source"
    );
    assert_ne!(
        clone_history["messages"][0]["id"],
        source_history["messages"][0]["id"]
    );
    assert_ne!(
        clone_history["messages"][1]["id"],
        source_history["messages"][1]["id"]
    );
    assert_ne!(
        clone_history["messages"][0]["id"],
        clone_history["messages"][1]["id"]
    );
    Ok(())
}

#[tokio::test]
async fn mounted_memory_thread_clone_applies_context_message_filters_and_limit() -> TestResult {
    let fx = fixture().await?;
    let router = memory_router(&fx).await?;
    seed_thread(
        &fx.pool,
        "mounted-memoryclone-options-source",
        "local",
        "Filtered source",
        json!({}),
    )
    .await?;
    for (id, text, created_at) in [
        (
            "mounted-memoryclone-options-old",
            "Before context window",
            "2026-03-03T00:00:01.000Z",
        ),
        (
            "mounted-memoryclone-options-selected-older",
            "Selected older message",
            "2026-03-03T00:00:01.750Z",
        ),
        (
            "mounted-memoryclone-options-selected",
            "Selected newest message",
            "2026-03-03T00:00:02.000Z",
        ),
        (
            "mounted-memoryclone-options-outside-window",
            "After context window",
            "2026-03-03T00:00:03.500Z",
        ),
    ] {
        seed_message(
            &fx.pool,
            id,
            "mounted-memoryclone-options-source",
            "local",
            "user",
            text,
            created_at,
        )
        .await?;
    }
    seed_message(
        &fx.pool,
        "mounted-memoryclone-options-id-excluded",
        "mounted-memoryclone-options-source",
        "local",
        "user",
        "Newer message excluded by ID filter",
        "2026-03-03T00:00:02.500Z",
    )
    .await?;

    seed_message(
        &fx.pool,
        "mounted-memoryclone-options-other-resource",
        "mounted-memoryclone-options-source",
        "other-resource",
        "user",
        "Must not leak across resource scope",
        "2026-03-03T00:00:02.750Z",
    )
    .await?;

    let (status, cloned) = send(
        &router,
        Method::POST,
        "/api/memory/threads/mounted-memoryclone-options-source/clone?agentId=code-agent",
        Some(json!({
            "newThreadId": "mounted-memoryclone-options-copy",
            "options": {
                "messageLimit": 1,
                "messageFilter": {
                    "messageIds": [
                        "mounted-memoryclone-options-old",
                        "mounted-memoryclone-options-selected-older",
                        "mounted-memoryclone-options-selected",
                        "mounted-memoryclone-options-other-resource",
                        "mounted-memoryclone-options-outside-window"
                    ],
                    "startDate": "2026-03-03T00:00:01.500Z",
                    "endDate": "2026-03-03T00:00:03.000Z"
                }
            }
        })),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{cloned}");
    assert_eq!(cloned["clonedMessages"].as_array().map(Vec::len), Some(1));
    assert_eq!(
        cloned["clonedMessages"][0]["content"]["parts"][0]["text"],
        "Selected newest message"
    );
    assert_eq!(
        cloned["clonedMessages"][0]["threadId"],
        "mounted-memoryclone-options-copy"
    );
    assert_eq!(cloned["clonedMessages"][0]["resourceId"], "local");

    let (status, persisted) = send(
        &router,
        Method::GET,
        "/api/memory/threads/mounted-memoryclone-options-copy/messages?resourceId=local",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{persisted}");
    assert_eq!(persisted["total"], 1);
    assert!(persisted["messages"][0]["id"].as_str().is_some());
    assert_ne!(
        persisted["messages"][0]["id"],
        "mounted-memoryclone-options-selected"
    );
    assert_eq!(
        persisted["messages"][0]["content"]["parts"][0]["text"],
        "Selected newest message"
    );
    let source_count = sqlx::query_scalar::<_, i64>(
        "SELECT COUNT(*) FROM scarlett_messages WHERE thread_id = 'mounted-memoryclone-options-source' AND \"resourceId\" = 'local'",
    )
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(source_count, 5);
    Ok(())
}

#[tokio::test]
async fn mounted_memory_thread_clone_rejects_unknown_options_and_invalid_resource_id() -> TestResult
{
    let fx = fixture().await?;
    let router = memory_router(&fx).await?;
    seed_thread(
        &fx.pool,
        "mounted-memoryclone-validation-source",
        "local",
        "Validation source",
        json!({}),
    )
    .await?;

    for (body, expected_issue) in [
        (
            json!({
                "newThreadId": "mounted-memoryclone-invalid-option",
                "options": {"unknownContextOption": true}
            }),
            json!({"field":"options.unknownContextOption","message":"Unrecognized key"}),
        ),
        (
            json!({
                "newThreadId": "mounted-memoryclone-invalid-top-level",
                "unknownCloneOption": true
            }),
            json!({"field":"unknownCloneOption","message":"Unrecognized key"}),
        ),
        (
            json!({
                "newThreadId": "mounted-memoryclone-invalid-filter",
                "options": {"messageFilter":{"unknownContextFilter": true}}
            }),
            json!({"field":"options.messageFilter.unknownContextFilter","message":"Unrecognized key"}),
        ),
        (
            json!({
                "newThreadId": "mounted-memoryclone-invalid-context-flag",
                "options": {"contextWindowOnly": "yes"}
            }),
            json!({"field":"options.contextWindowOnly","message":"Expected a boolean"}),
        ),
        (
            json!({
                "newThreadId": "mounted-memoryclone-invalid-resource",
                "resourceId": ["local"]
            }),
            json!({"field":"resourceId","message":"Expected a string"}),
        ),
    ] {
        let (status, body) = send(
            &router,
            Method::POST,
            "/api/memory/threads/mounted-memoryclone-validation-source/clone?agentId=code-agent",
            Some(body),
        )
        .await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert_eq!(body["error"], "Invalid request body");
        assert_eq!(body["issues"].as_array().map(Vec::len), Some(1));
        assert_eq!(body["issues"][0], expected_issue);
    }

    let clones = sqlx::query_scalar::<_, i64>(
        "SELECT COUNT(*) FROM scarlett_threads WHERE id IN ('mounted-memoryclone-invalid-option', 'mounted-memoryclone-invalid-top-level', 'mounted-memoryclone-invalid-filter', 'mounted-memoryclone-invalid-context-flag', 'mounted-memoryclone-invalid-resource')",
    )
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(clones, 0);
    Ok(())
}

#[tokio::test]
async fn mounted_memory_thread_transfer_moves_history_and_leaves_other_threads_untouched()
-> TestResult {
    let fx = fixture().await?;
    let router = memory_router(&fx).await?;
    seed_thread(
        &fx.pool,
        "mounted-memoryclone-transfer",
        "local",
        "Transfer me",
        json!({}),
    )
    .await?;
    seed_message(
        &fx.pool,
        "mounted-memoryclone-transfer-user",
        "mounted-memoryclone-transfer",
        "local",
        "user",
        "Keep this question",
        "2026-03-02T00:00:01.000Z",
    )
    .await?;
    seed_message(
        &fx.pool,
        "mounted-memoryclone-transfer-assistant",
        "mounted-memoryclone-transfer",
        "local",
        "assistant",
        "Keep this answer",
        "2026-03-02T00:00:02.000Z",
    )
    .await?;
    seed_thread(
        &fx.pool,
        "mounted-memoryclone-unrelated",
        "local",
        "Unrelated conversation",
        json!({}),
    )
    .await?;
    seed_message(
        &fx.pool,
        "mounted-memoryclone-unrelated-message",
        "mounted-memoryclone-unrelated",
        "local",
        "user",
        "Stay here",
        "2026-03-02T00:00:03.000Z",
    )
    .await?;

    sqlx::query(
        r#"INSERT INTO controller_thread_category_grants (thread_id, resource_id, category, tool_name)
           VALUES ('mounted-memoryclone-transfer', 'local', 'edit', 'factory_apply_patch')"#,
    )
    .execute(&fx.pool)
    .await?;
    let (status, transferred) = send(
        &router,
        Method::POST,
        "/api/memory/threads/mounted-memoryclone-transfer/transfer?agentId=code-agent",
        Some(json!({"resourceId":"remote"})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{transferred}");
    assert_eq!(transferred["id"], "mounted-memoryclone-transfer");
    assert_eq!(transferred["resourceId"], "remote");
    let surviving: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM controller_thread_category_grants WHERE thread_id='mounted-memoryclone-transfer'",
    )
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(surviving, 0);

    let moved = sqlx::query_scalar::<_, Value>(
        r#"SELECT jsonb_build_object(
               'resourceId', t."resourceId",
               'messages', COALESCE(jsonb_agg(jsonb_build_object(
                   'id', m.id, 'threadId', m.thread_id, 'resourceId', m."resourceId",
                   'role', m.role, 'content', m.content::json
               ) ORDER BY m."createdAt", m.id) FILTER (WHERE m.id IS NOT NULL), '[]'::jsonb)
           )
           FROM scarlett_threads t LEFT JOIN scarlett_messages m ON m.thread_id=t.id
           WHERE t.id=$1 GROUP BY t.id"#,
    )
    .bind("mounted-memoryclone-transfer")
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(moved["resourceId"], "remote");
    assert_eq!(moved["messages"].as_array().map(Vec::len), Some(2));
    assert_eq!(
        moved["messages"][0]["id"],
        "mounted-memoryclone-transfer-user"
    );
    assert_eq!(
        moved["messages"][0]["threadId"],
        "mounted-memoryclone-transfer"
    );
    assert_eq!(moved["messages"][0]["resourceId"], "remote");
    assert_eq!(moved["messages"][0]["role"], "user");
    assert_eq!(
        moved["messages"][0]["content"]["parts"][0]["text"],
        "Keep this question"
    );
    assert_eq!(
        moved["messages"][1]["id"],
        "mounted-memoryclone-transfer-assistant"
    );
    assert_eq!(moved["messages"][1]["resourceId"], "remote");
    assert_eq!(moved["messages"][1]["role"], "assistant");
    assert_eq!(
        moved["messages"][1]["content"]["parts"][0]["text"],
        "Keep this answer"
    );

    let unrelated = sqlx::query_scalar::<_, Value>(
        r#"SELECT jsonb_build_object('resourceId',t."resourceId",'messageResourceId',m."resourceId",'text',m.content::json #>> '{parts,0,text}')
           FROM scarlett_threads t JOIN scarlett_messages m ON m.thread_id=t.id WHERE t.id=$1"#,
    )
    .bind("mounted-memoryclone-unrelated")
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(unrelated["resourceId"], "local");
    assert_eq!(unrelated["messageResourceId"], "local");
    assert_eq!(unrelated["text"], "Stay here");

    let (status, old_scope) = send(
        &router,
        Method::GET,
        "/api/memory/threads/mounted-memoryclone-transfer/messages?resourceId=local",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::FORBIDDEN, "{old_scope}");
    assert_eq!(
        old_scope["error"],
        "Access denied: thread belongs to a different resource"
    );

    sqlx::query(
        r#"INSERT INTO controller_thread_category_grants (thread_id, resource_id, category, tool_name)
           VALUES ('mounted-memoryclone-transfer', 'remote', 'edit', 'factory_apply_patch')"#,
    )
    .execute(&fx.pool)
    .await?;
    let (status, returned) = send(
        &router,
        Method::POST,
        "/api/memory/threads/mounted-memoryclone-transfer/transfer?agentId=code-agent",
        Some(json!({"resourceId":"local"})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{returned}");
    let surviving: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM controller_thread_category_grants WHERE thread_id='mounted-memoryclone-transfer'",
    )
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(surviving, 0);

    seed_thread(
        &fx.pool,
        "mounted-memoryclone-query-owner",
        "local",
        "Query owner",
        json!({}),
    )
    .await?;
    let (status, denied) = send(
        &router,
        Method::POST,
        "/api/memory/threads/mounted-memoryclone-query-owner/transfer?resourceId=other",
        Some(json!({"resourceId":"remote"})),
    )
    .await?;
    assert_eq!(status, StatusCode::FORBIDDEN, "{denied}");
    let owner: String = sqlx::query_scalar(
        r#"SELECT "resourceId" FROM scarlett_threads WHERE id='mounted-memoryclone-query-owner'"#,
    )
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(owner, "local");
    Ok(())
}
