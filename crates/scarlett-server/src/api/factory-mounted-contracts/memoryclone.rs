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
    let router = router_for(&fx).await?;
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
    let id_map = cloned["messageIdMap"]
        .as_object()
        .ok_or("clone response omitted messageIdMap")?;
    assert_eq!(id_map.len(), 2);
    assert_ne!(
        id_map["mounted-memoryclone-user"],
        "mounted-memoryclone-user"
    );
    assert_ne!(
        id_map["mounted-memoryclone-assistant"],
        "mounted-memoryclone-assistant"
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
    assert_eq!(
        clone_history["messages"][0]["id"],
        id_map["mounted-memoryclone-user"]
    );
    assert_eq!(clone_history["messages"][0]["threadId"], CLONE_THREAD);
    assert_eq!(clone_history["messages"][0]["resourceId"], "local");
    assert_eq!(clone_history["messages"][0]["role"], "user");
    assert_eq!(
        clone_history["messages"][0]["content"]["parts"][0]["text"],
        "Question from the source"
    );
    assert_eq!(
        clone_history["messages"][1]["id"],
        id_map["mounted-memoryclone-assistant"]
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
    Ok(())
}

#[tokio::test]
async fn mounted_memory_thread_transfer_moves_history_and_leaves_other_threads_untouched()
-> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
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
    Ok(())
}
