mod support;

use mastra_pg::mastra_memory::{
    MemoryError, NewMessage, Order, append_turn, ensure_thread, list_messages, save_messages,
};
use serde_json::json;

#[tokio::test]
#[ignore = "needs the disposable PostgreSQL lab"]
async fn append_turn_preserves_history_and_rejects_stale_writes()
-> Result<(), Box<dyn std::error::Error>> {
    support::with_scratch_database(
        include_str!("fixtures/memory_threads_ddl.sql"),
        |pool| async move {
            for thread in ["one", "two"] {
                assert!(ensure_thread(&pool, thread, "local").await?);
            }
            let original = NewMessage {
                id: "prior",
                thread_id: "one",
                resource_id: "local",
                role: "assistant",
                content: r#"{"text":"first"}"#,
                created_at: Some("2026-12-01T12:00:00Z"),
            };
            append_turn(&pool, &[original], None).await?;
            let read = || list_messages(&pool, "one", "local", 0, 10, Order::Asc);
            let prior = read().await?.remove(0);
            let continuation = NewMessage {
                content: r#"{"text":"first and second"}"#,
                ..original
            };
            append_turn(&pool, &[continuation], Some(&prior)).await?;
            let saved = read().await?;
            assert_eq!(saved[0]["content"], json!({"text":"first and second"}));
            assert_eq!(saved[0]["createdAt"], prior["createdAt"]);

            let input = NewMessage {
                id: "new",
                role: "user",
                ..original
            };
            for (collision, expected) in [
                (original, None),
                (original, Some(&prior)),
                (
                    NewMessage {
                        role: "user",
                        ..original
                    },
                    Some(&saved[0]),
                ),
                (
                    NewMessage {
                        thread_id: "two",
                        ..original
                    },
                    None,
                ),
                (input, None),
            ] {
                let result = append_turn(&pool, &[input, collision], expected).await;
                assert!(matches!(result, Err(MemoryError::MessageScope)));
                assert_eq!(read().await?, saved);
            }
            save_messages(&pool, &[original]).await?;
            assert_eq!(read().await?, [prior]);
            Ok(())
        },
    )
    .await
}
