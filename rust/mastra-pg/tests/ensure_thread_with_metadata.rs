mod support;

use mastra_pg::mastra_memory::{MemoryError, ensure_thread_with_metadata, get_thread};
use serde_json::json;

#[tokio::test]
async fn scoped_thread_creation_is_idempotent_and_preserves_existing_metadata()
-> Result<(), Box<dyn std::error::Error>> {
    support::with_scratch_database(
        include_str!("fixtures/memory_threads_ddl.sql"),
        |pool| async move {
            let initial = json!({
                "currentModeId":"build",
                "currentModelId":"openai/gpt-5.6-sol",
                "modelPersistenceVersion":2,
                "ownerId":"user-a",
                "createdBy":"user-a"
            });
            let concurrent = json!({
                "currentModeId":"build",
                "currentModelId":"openai/gpt-5.6-sol",
                "modelPersistenceVersion":2,
                "ownerId":"user-b",
                "createdBy":"user-b"
            });
            let (first, second) = tokio::join!(
                ensure_thread_with_metadata(&pool, "thread-a", "resource-a", &initial),
                ensure_thread_with_metadata(&pool, "thread-a", "resource-a", &concurrent),
            );
            let created = [first?, second?];
            assert_eq!(created.into_iter().filter(|value| *value).count(), 1);
            let stored = get_thread(&pool, "thread-a", "resource-a")
                .await?
                .ok_or("thread creation did not persist")?["metadata"]
                .clone();
            assert!(stored == initial || stored == concurrent);
            assert!(stored.get("factorySessionId").is_none());

            let retry = json!({"currentModeId":"changed","ownerId":"other-user"});
            assert!(!ensure_thread_with_metadata(&pool, "thread-a", "resource-a", &retry).await?);
            let retried = get_thread(&pool, "thread-a", "resource-a")
                .await?
                .ok_or("retry removed the thread")?;
            assert_eq!(retried["metadata"], stored);
            assert!(matches!(
                ensure_thread_with_metadata(&pool, "thread-a", "resource-b", &retry).await,
                Err(MemoryError::ThreadNotFound(id)) if id == "thread-a"
            ));
            assert!(get_thread(&pool, "thread-a", "resource-b").await?.is_none());
            Ok(())
        },
    )
    .await
}
