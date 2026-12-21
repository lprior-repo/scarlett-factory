use super::*;

#[tokio::test]
async fn mounted_memory_save_and_delete_roundtrip_handles_generated_missing_and_mixed_scope_ids()
-> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    for (id, resource_id) in [
        ("memory-messages-a", "local"),
        ("memory-messages-b", "other-resource"),
    ] {
        sqlx::query(
            r#"INSERT INTO scarlett_threads (id, "resourceId", title, metadata, "createdAt", "updatedAt", "createdAtZ", "updatedAtZ")
               VALUES ($1, $2, 'mounted messages', '{}'::jsonb, NOW(), NOW(), NOW(), NOW())"#,
        )
        .bind(id)
        .bind(resource_id)
        .execute(&fx.pool)
        .await?;
    }

    let first_content = json!({
        "format": 2,
        "parts": [{"type": "text", "text": "generated message"}]
    });
    let second_content = json!({
        "format": 2,
        "parts": [{"type": "text", "text": "different resource"}]
    });
    let retained_content = json!({
        "format": 2,
        "parts": [{"type": "text", "text": "retain this message"}]
    });
    let (status, saved) = send(
        &router,
        Method::POST,
        "/api/memory/save-messages?agentId=code-agent",
        Some(json!({"messages": [
            {
                "threadId": "memory-messages-a",
                "resourceId": "local",
                "role": "user",
                "content": first_content,
                "createdAt": "2025-04-01T00:00:00.000Z"
            },
            {
                "id": "memory-messages-other-resource",
                "threadId": "memory-messages-b",
                "resourceId": "other-resource",
                "role": "assistant",
                "content": second_content,
                "createdAt": "2025-04-01T00:01:00.000Z"
            },
            {
                "id": "memory-messages-retained",
                "threadId": "memory-messages-a",
                "resourceId": "local",
                "role": "assistant",
                "content": retained_content
            }
        ]})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{saved}");
    assert_eq!(saved["messages"].as_array().map(Vec::len), Some(3));
    assert_eq!(saved["messages"][0]["threadId"], "memory-messages-a");
    assert_eq!(saved["messages"][0]["resourceId"], "local");
    assert_eq!(saved["messages"][0]["role"], "user");
    assert_eq!(saved["messages"][0]["content"], first_content);
    assert_eq!(saved["messages"][1]["content"], second_content);
    let generated_id = saved["messages"][0]["id"]
        .as_str()
        .filter(|id| !id.is_empty())
        .ok_or("save response did not provide an ID for the message without one")?;
    assert_eq!(saved["messages"][1]["id"], "memory-messages-other-resource");

    let saved_generated: Value = sqlx::query_scalar(
        r#"SELECT json_build_object('id', id, 'threadId', thread_id, 'resourceId', "resourceId", 'role', role, 'content', content::json)
           FROM scarlett_messages WHERE id = $1"#,
    )
    .bind(generated_id)
    .fetch_optional(&fx.pool)
    .await?
    .ok_or("generated message was not persisted")?;
    assert_eq!(saved_generated["id"], generated_id);
    assert_eq!(saved_generated["threadId"], "memory-messages-a");
    assert_eq!(saved_generated["resourceId"], "local");
    assert_eq!(saved_generated["role"], "user");
    assert_eq!(saved_generated["content"], first_content);

    let saved_other: Value = sqlx::query_scalar(
        r#"SELECT json_build_object('id', id, 'threadId', thread_id, 'resourceId', "resourceId", 'role', role, 'content', content::json)
           FROM scarlett_messages WHERE id = $1"#,
    )
    .bind("memory-messages-other-resource")
    .fetch_optional(&fx.pool)
    .await?
    .ok_or("second scoped message was not persisted")?;
    assert_eq!(saved_other["threadId"], "memory-messages-b");
    assert_eq!(saved_other["resourceId"], "other-resource");
    assert_eq!(saved_other["content"], second_content);

    let thread_ids = vec![
        "memory-messages-a".to_owned(),
        "memory-messages-b".to_owned(),
    ];
    sqlx::query(
        r#"UPDATE scarlett_threads
           SET "updatedAt" = TIMESTAMP '2000-01-01 00:00:00',
               "updatedAtZ" = TIMESTAMPTZ '2000-01-01 00:00:00Z'
           WHERE id = ANY($1)"#,
    )
    .bind(&thread_ids)
    .execute(&fx.pool)
    .await?;

    let (status, deleted) = send(
        &router,
        Method::POST,
        "/api/memory/messages/delete?agentId=code-agent",
        Some(json!({"messageIds": [generated_id, "memory-messages-other-resource", "absent-message-id"]})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{deleted}");
    assert_eq!(
        deleted,
        json!({"success": true, "message": "3 messages deleted successfully"})
    );

    let advanced_threads: Vec<String> = sqlx::query_scalar(
        r#"SELECT id FROM scarlett_threads
           WHERE id = ANY($1)
             AND "updatedAt" > TIMESTAMP '2000-01-01 00:00:00'
             AND "updatedAtZ" > TIMESTAMPTZ '2000-01-01 00:00:00Z'
           ORDER BY id"#,
    )
    .bind(&thread_ids)
    .fetch_all(&fx.pool)
    .await?;
    assert_eq!(advanced_threads, thread_ids);

    for id in [
        generated_id,
        "memory-messages-other-resource",
        "absent-message-id",
    ] {
        let remaining: Option<String> =
            sqlx::query_scalar("SELECT id FROM scarlett_messages WHERE id = $1")
                .bind(id)
                .fetch_optional(&fx.pool)
                .await?;
        assert_eq!(
            remaining, None,
            "deleted or missing ID {id} remained present"
        );
    }
    let retained: Value = sqlx::query_scalar(
        r#"SELECT json_build_object('threadId', thread_id, 'resourceId', "resourceId", 'content', content::json)
           FROM scarlett_messages WHERE id = 'memory-messages-retained'"#,
    )
    .fetch_optional(&fx.pool)
    .await?
    .ok_or("delete removed an unrequested message")?;
    assert_eq!(retained["threadId"], "memory-messages-a");
    assert_eq!(retained["resourceId"], "local");
    assert_eq!(retained["content"], retained_content);
    Ok(())
}
