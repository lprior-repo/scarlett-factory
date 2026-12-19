#[path = "support/mod.rs"]
mod support;

use scarlett_runtime::pg::mastra_memory::{
    NewMessage, Order, ensure_thread, list_messages, save_messages,
};
use serde_json::Value;

#[tokio::test]
async fn signal_round_trips_with_the_original_task_type() -> Result<(), Box<dyn std::error::Error>>
{
    support::with_scratch_database(
        include_str!("fixtures/memory_threads_ddl.sql"),
        |pool| async move {
            let mut expected: Value =
                serde_json::from_str(include_str!("fixtures/task_signal.json"))?;
            let thread_id = "stream-task-flow-openai";
            let resource_id = "local";
            assert!(ensure_thread(&pool, thread_id, resource_id).await?);
            let timestamp = "2026-01-01T00:00:00.000Z";
            expected["createdAt"] = timestamp.into();
            save_messages(
                &pool,
                &[NewMessage {
                    id: "<uuid>",
                    thread_id,
                    resource_id,
                    role: "signal",
                    content: &expected["content"].to_string(),
                    created_at: Some(timestamp),
                }],
            )
            .await?;
            assert_eq!(
                list_messages(&pool, thread_id, resource_id, 0, 10, Order::Asc).await?,
                vec![expected]
            );
            Ok(())
        },
    )
    .await
}
