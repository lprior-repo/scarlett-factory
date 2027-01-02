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
    content: &str,
) -> TestResult {
    let content = json!({
        "format": 2,
        "parts": [{"type": "text", "text": content}]
    });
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

async fn seed_observation(
    pool: &sqlx::PgPool,
    id: &str,
    thread_id: &str,
    resource_id: &str,
    observations: &str,
) -> TestResult {
    sqlx::query(
        r#"INSERT INTO scarlett_observational_memory
           (id, "lookupKey", scope, "resourceId", "threadId", "activeObservations", "activeObservationsPendingUpdate",
            "originType", config, "generationCount", "pendingMessageTokens", "totalTokensObserved",
            "observationTokenCount", "isObserving", "isReflecting", "isBufferingObservation",
            "isBufferingReflection", "lastBufferedAtTokens", "createdAt", "updatedAt")
           VALUES ($1, $2, 'thread', $3, $4, $5, $6, 'observation', '{}', 2, 7, 31, 12,
                   false, false, false, false, 0, NOW(), NOW())"#,
    )
    .bind(id)
    .bind(format!("thread:{thread_id}"))
    .bind(resource_id)
    .bind(thread_id)
    .bind(observations)
    .bind(format!("Pending notes for {thread_id}"))
    .execute(pool)
    .await?;
    Ok(())
}

#[tokio::test]
async fn mounted_observational_memory_and_buffer_status_read_the_requested_stored_record()
-> TestResult {
    let fx = fixture().await?;
    let router = memory_router(&fx).await?;
    let resource_id = "memory-observation-resource";
    seed_thread(&fx.pool, "memory-observation-thread-a", resource_id).await?;
    seed_thread(&fx.pool, "memory-observation-thread-b", resource_id).await?;
    seed_observation(
        &fx.pool,
        "memory-observation-record-a",
        "memory-observation-thread-a",
        resource_id,
        "Thread A's durable observation",
    )
    .await?;
    seed_observation(
        &fx.pool,
        "memory-observation-record-b",
        "memory-observation-thread-b",
        resource_id,
        "Thread B's private observation",
    )
    .await?;

    let (status, response) = send(
        &router,
        Method::GET,
        "/api/memory/observational-memory?agentId=code-agent&resourceId=memory-observation-resource&threadId=memory-observation-thread-a",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{response}");
    assert_eq!(response["record"]["id"], "memory-observation-record-a");
    assert_eq!(
        response["record"]["threadId"],
        "memory-observation-thread-a"
    );
    assert_eq!(response["record"]["resourceId"], resource_id);
    assert_eq!(
        response["record"]["activeObservations"],
        "Thread A's durable observation"
    );
    assert_ne!(
        response["record"]["activeObservations"],
        "Thread B's private observation"
    );
    assert_eq!(
        response["record"]["bufferedObservations"],
        "Pending notes for memory-observation-thread-a"
    );

    let (status, buffered) = send(
        &router,
        Method::POST,
        "/api/memory/observational-memory/buffer-status",
        Some(json!({
            "agentId": "code-agent",
            "resourceId": resource_id,
            "threadId": "memory-observation-thread-b"
        })),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{buffered}");
    assert_eq!(buffered["record"]["id"], "memory-observation-record-b");
    assert_eq!(
        buffered["record"]["threadId"],
        "memory-observation-thread-b"
    );
    assert_eq!(
        buffered["record"]["activeObservations"],
        "Thread B's private observation"
    );
    assert_ne!(buffered["record"]["id"], response["record"]["id"]);
    assert_eq!(buffered["record"]["pendingMessageTokens"], 7);
    Ok(())
}

#[tokio::test]
async fn mounted_memory_search_uses_only_first_text_part_as_searchable_content() -> TestResult {
    let fx = fixture().await?;
    let router = memory_router(&fx).await?;
    seed_thread(
        &fx.pool,
        "memory-search-parts-thread",
        "memory-search-parts-resource",
    )
    .await?;
    let content = json!({
        "format": 2,
        "parts": [
            {"type": "text", "text": "Primary searchable phrase"},
            {"type": "image", "url": "unused"},
            {"type": "text", "text": "Secondary searchable phrase"}
        ],
        "content": "Primary searchable phrase Secondary searchable phrase"
    });
    sqlx::query(
        r#"INSERT INTO scarlett_messages (id, thread_id, content, role, type, "createdAt", "createdAtZ", "resourceId")
           VALUES ($1, $2, $3, 'user', 'v2', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z', $4)"#,
    )
    .bind("memory-search-parts-message")
    .bind("memory-search-parts-thread")
    .bind(content.to_string())
    .bind("memory-search-parts-resource")
    .execute(&fx.pool)
    .await?;

    let (status, response) = send(
        &router,
        Method::GET,
        "/api/memory/search?agentId=code-agent&searchQuery=Primary%20searchable&resourceId=memory-search-parts-resource",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{response}");
    assert_eq!(response["count"], 1);
    assert_eq!(
        response["results"][0]["content"],
        "Primary searchable phrase"
    );

    let (status, response) = send(
        &router,
        Method::GET,
        "/api/memory/search?agentId=code-agent&searchQuery=Secondary%20searchable&resourceId=memory-search-parts-resource",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{response}");
    assert_eq!(response["count"], 0, "{response}");
    Ok(())
}
#[tokio::test]
async fn mounted_memory_search_reads_disposable_messages_from_storage_without_cross_resource_leaks()
-> TestResult {
    let fx = fixture().await?;
    let router = memory_router(&fx).await?;
    seed_thread(
        &fx.pool,
        "memory-search-thread-local",
        "memory-search-resource-local",
    )
    .await?;
    seed_message(
        &fx.pool,
        "memory-search-message-local",
        "memory-search-thread-local",
        "memory-search-resource-local",
        "Disposable inspectionneedle message from local memory storage",
    )
    .await?;
    seed_thread(
        &fx.pool,
        "memory-search-thread-other",
        "memory-search-resource-other",
    )
    .await?;
    seed_message(
        &fx.pool,
        "memory-search-message-other",
        "memory-search-thread-other",
        "memory-search-resource-other",
        "Disposable inspectionneedle message from a different resource",
    )
    .await?;

    let (status, response) = send(
        &router,
        Method::GET,
        "/api/memory/search?agentId=code-agent&searchQuery=inspectionneedle&resourceId=memory-search-resource-local&limit=10",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{response}");
    assert_eq!(response["query"], "inspectionneedle");
    assert_eq!(response["searchScope"], "resource");
    assert_eq!(response["searchType"], "text");
    let results = response["results"]
        .as_array()
        .ok_or("search results missing")?;
    assert_eq!(results.len(), 1, "{response}");
    assert_eq!(response["count"], 1);
    assert_eq!(results[0]["id"], "memory-search-message-local");
    assert_eq!(results[0]["threadId"], "memory-search-thread-local");
    assert_eq!(
        results[0]["content"],
        "Disposable inspectionneedle message from local memory storage"
    );
    assert!(
        results
            .iter()
            .all(|result| result["id"] != "memory-search-message-other"),
        "{response}"
    );
    Ok(())
}
