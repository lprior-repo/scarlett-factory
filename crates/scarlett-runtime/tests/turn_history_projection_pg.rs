use std::error::Error;

use scarlett_runtime::pg::controller_turn_messages::TurnScope;
use scarlett_runtime::turn::thread_history::ThreadHistory;
use scarlett_runtime::turn_pg::history::{load_prompt_history, load_thread_history};
use serde_json::{Value, json};
use sqlx::PgPool;

#[path = "pg/support/mod.rs"]
mod support;

const DDL: &str = include_str!("pg/fixtures/memory_threads_ddl.sql");
const THREAD_ID: &str = "history-projection-thread";
const RESOURCE_ID: &str = "history-projection-resource";

async fn seed_history(pool: &PgPool) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"INSERT INTO public.scarlett_threads
           (id, "resourceId", title, "createdAt", "updatedAt")
           VALUES ($1, $2, '', '2026-12-01T00:00:00Z', '2026-12-01T00:00:00Z')"#,
    )
    .bind(THREAD_ID)
    .bind(RESOURCE_ID)
    .execute(pool)
    .await?;

    for index in 0..514 {
        let (role, content) = if index == 64 {
            (
                "assistant",
                json!({"format": 2, "parts": [{
                    "type": "tool-invocation",
                    "toolInvocation": {
                        "state": "result",
                        "toolCallId": "cutoff-call",
                        "toolName": "echo",
                        "args": {"text": "before-window"},
                        "result": "before-window"
                    }
                }]}),
            )
        } else {
            (
                "user",
                json!({"format": 2, "parts": [{"type": "text", "text": format!("row-{index:03}")}]}),
            )
        };
        let id = format!("history-{index:03}");
        let created_at = format!(
            "2026-12-01T00:00:{:02}.{:03}Z",
            index / 100,
            (index % 100) * 10
        );
        sqlx::query(
            r#"INSERT INTO public.scarlett_messages
               (id, thread_id, content, role, type, "createdAt", "resourceId")
               VALUES ($1, $2, $3, $4, $5, $6::timestamp, $7)"#,
        )
        .bind(id)
        .bind(THREAD_ID)
        .bind(content.to_string())
        .bind(role)
        .bind("text")
        .bind(created_at)
        .bind(RESOURCE_ID)
        .execute(pool)
        .await?;
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires the in-process disposable PostgreSQL lab"]
async fn prompt_history_sql_caps_rows_and_drops_a_cutoff_tool_exchange()
-> Result<(), Box<dyn Error>> {
    support::with_scratch_database(DDL, |pool| async move {
        seed_history(&pool).await?;
        let scope = TurnScope {
            thread_id: THREAD_ID,
            resource_id: RESOURCE_ID,
        };

        let prompt_history = load_prompt_history(&pool, scope).await?;
        // Two rows over the limit drop a whole step of 64, so the window starts where it
        // started before and where it will start for the next 62 rows.
        assert_eq!(prompt_history.rows().len(), 450);
        assert_eq!(prompt_history.rows()[0]["id"], "history-064");
        assert_eq!(prompt_history.rows()[449]["id"], "history-513");

        let prompt = prompt_history.prompt_messages()?;
        assert_eq!(prompt.len(), 449);
        assert_eq!(prompt[0], json!({"role": "user", "content": "row-065"}));
        assert!(prompt.iter().all(|message| message["role"] == "user"));
        assert!(!prompt.iter().any(is_tool_message));
        assert!(
            !prompt
                .iter()
                .any(|message| message.get("tool_calls").is_some())
        );

        let full_history = load_thread_history(&pool, scope).await?;
        assert_eq!(full_history.rows().len(), 514);
        assert_eq!(full_history.rows()[64]["id"], "history-064");
        Ok(())
    })
    .await
}

fn is_tool_message(message: &Value) -> bool {
    message["role"] == "tool"
}
