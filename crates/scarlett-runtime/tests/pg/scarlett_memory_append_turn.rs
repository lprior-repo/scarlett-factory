#[path = "support/mod.rs"]
mod support;

use scarlett_runtime::pg::scarlett_memory::{
    MemoryError, NewMessage, Order, append_turn, append_turn_in, ensure_thread, list_messages,
    save_messages,
};
use serde_json::json;

#[tokio::test]
#[ignore = "needs the disposable PostgreSQL lab"]
async fn append_turn_preserves_history_and_rejects_stale_writes()
-> Result<(), Box<dyn std::error::Error>> {
    support::with_scratch_database(
        support::MEMORY_THREADS_SCHEMA,
        |pool| async move {
            sqlx::raw_sql(concat!(
                include_str!("fixtures/om_lifecycle/schema.sql"),
                "\nRESET search_path;",
            ))
                .execute(&pool)
                .await?;
            for thread in ["one", "two"] {
                assert!(ensure_thread(&pool, thread, "local").await?);
            }
            sqlx::query(
                r#"INSERT INTO public.scarlett_messages
                   (id, thread_id, content, role, type, "createdAt", "createdAtZ", "resourceId")
                   VALUES ('legacy', 'one', 'old plain text', 'assistant', 'v2',
                           '2026-12-01T11:00:00', '2026-12-01T11:00:00Z', 'local')"#,
            )
            .execute(&pool)
            .await?;
            let legacy_messages = list_messages(&pool, "one", "local", 0, 10, Order::Asc).await?;
            assert_eq!(legacy_messages.len(), 1);
            let legacy = legacy_messages[0].clone();
            assert_eq!(legacy["content"], "old plain text");
            let unobserved = scarlett_runtime::pg::scarlett_memory::unobserved_messages(
                &pool, "one", "local",
            )
            .await?;
            assert_eq!(unobserved[0]["content"], "old plain text");
            let repaired = NewMessage {
                id: "legacy",
                thread_id: "one",
                resource_id: "local",
                role: "assistant",
                content: r#"{"text":"repaired"}"#,
                created_at: None,
            };
            append_turn(&pool, &[repaired], Some(&legacy)).await?;
            let repaired_messages = list_messages(&pool, "one", "local", 0, 10, Order::Asc).await?;
            assert_eq!(repaired_messages.len(), 1);
            assert_eq!(repaired_messages[0]["content"], json!({"text":"repaired"}));
            assert_eq!(repaired_messages[0]["createdAt"], "2026-12-01T11:00:00.000Z");
            sqlx::query("DELETE FROM public.scarlett_messages WHERE id='legacy'")
                .execute(&pool)
                .await?;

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

#[tokio::test]
#[ignore = "needs the disposable PostgreSQL lab"]
async fn local_dst_fallback_does_not_invert_new_message_order()
-> Result<(), Box<dyn std::error::Error>> {
    support::with_scratch_database(
        support::MEMORY_THREADS_SCHEMA,
        |pool| async move {
            assert!(ensure_thread(&pool, "dst", "local").await?);
            let mut writer = pool.begin().await?;
            sqlx::query("SET LOCAL timezone TO 'America/New_York'")
                .execute(&mut *writer)
                .await?;
            let first = NewMessage {
                id: "first",
                thread_id: "dst",
                resource_id: "local",
                role: "user",
                content: r#"{"format":2,"parts":[{"type":"text","text":"request"}],"content":"request"}"#,
                created_at: Some("2026-11-01T05:59:59.500Z"),
            };
            let second = NewMessage {
                id: "second",
                role: "assistant",
                content: r#"{"format":2,"parts":[{"type":"text","text":"reply"}],"content":"reply"}"#,
                created_at: Some("2026-11-01T06:00:00.500Z"),
                ..first
            };
            append_turn_in(&mut writer, &[first, second], None).await?;
            writer.commit().await?;

            let head = list_messages(&pool, "dst", "local", 0, 1, Order::Asc).await?;
            let tail = list_messages(&pool, "dst", "local", 0, 1, Order::Desc).await?;
            assert_eq!(head.len(), 1);
            assert_eq!(head[0]["id"], "first");
            assert_eq!(head[0]["createdAt"], "2026-11-01T05:59:59.500Z");
            assert_eq!(tail.len(), 1);
            assert_eq!(tail[0]["id"], "second");
            assert_eq!(tail[0]["createdAt"], "2026-11-01T06:00:00.500Z");
            Ok(())
        },
    )
    .await
}
