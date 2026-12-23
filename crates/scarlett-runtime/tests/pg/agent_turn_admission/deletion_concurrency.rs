use super::*;
use scarlett_runtime::pg::agent_turn_admission::{
    ClaimOutcome, Settlement, begin_effect, claim_next_turn, settle_admission_turn,
};
use scarlett_runtime::pg::memory_threads::delete_thread;
use scarlett_runtime::pg::scarlett_memory::NewMessage;
use serde_json::json;

fn settlement<'a>(
    thread: &'a str,
    resource: &'a str,
    user_body: &'a str,
    assistant_body: &'a str,
    ts_user: &'a str,
    ts_assistant: &'a str,
) -> Settlement<'a> {
    Settlement::Completed {
        detail: json!({"status": "ok"}),
        user: NewMessage {
            id: "msg-del-u",
            thread_id: thread,
            resource_id: resource,
            role: "user",
            content: v2_text_body(user_body),
            created_at: Some(ts_user),
        },
        assistant: NewMessage {
            id: "msg-del-a",
            thread_id: thread,
            resource_id: resource,
            role: "assistant",
            content: v2_text_body(assistant_body),
            created_at: Some(ts_assistant),
        },
    }
}

async fn count_rows(
    pool: &sqlx::PgPool,
    table: &str,
    column: &str,
    key: &str,
) -> Result<i64, Box<dyn Error + Send + Sync>> {
    let sql = format!("SELECT count(*) FROM {table} WHERE {column} = $1");
    Ok(sqlx::query_scalar(&sql).bind(key).fetch_one(pool).await?)
}

/// A delete against a live nonterminal admission is rejected by the thread
/// guard; the settlement then completes normally.
#[tokio::test]
#[ignore = "requires disposable PostgreSQL lab: SCARLETT_PG_WORKFLOW_DISPOSABLE_DB=yes + SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn delete_rejected_while_admission_nonterminal() -> Result<(), Box<dyn Error + Send + Sync>> {
    with_scratch(|pool, _options| async move {
        const THREAD: &str = "del-guard";
        const RESOURCE: &str = "resource-alpha";
        scarlett_runtime::pg::scarlett_memory::ensure_thread(&pool, THREAD, RESOURCE).await?;
        let admitted = admit(&pool, THREAD, RESOURCE, json!({"turn": 1})).await?;
        let claimed = claim_next_turn(&pool, RESOURCE, THREAD, "owner-1", 600_000).await?;
        let ClaimOutcome::Claimed(_, _) = claimed else {
            return Err(io::Error::other(format!("expected Claimed, got {claimed:?}")).into());
        };
        let permission = begin_effect(
            &pool,
            RESOURCE,
            THREAD,
            &admitted.admission_id,
            1,
            "owner-1",
            600_000,
        )
        .await?;

        let rejected = delete_thread(&pool, THREAD).await;
        let Err(scarlett_runtime::pg::memory_threads::MemoryThreadError::Database(source)) =
            rejected
        else {
            return Err(io::Error::other(format!(
                "a nonterminal delete must be rejected by the guard, got {rejected:?}"
            ))
            .into());
        };
        let message = source.to_string();
        assert!(
            message.contains("nonterminal"),
            "the guard rejection must name the nonterminal admission, got {message}"
        );
        assert_eq!(
            count_rows(&pool, "scarlett_threads", "id", THREAD).await?,
            1
        );

        let settled = settle_admission_turn(
            &pool,
            RESOURCE,
            THREAD,
            &permission,
            &settlement(
                THREAD,
                RESOURCE,
                "guard prompt",
                "guard answer",
                "2026-12-16T10:00:00.000Z",
                "2026-12-16T10:00:01.000Z",
            ),
        )
        .await?;
        assert_eq!(settled.state, AdmissionState::Completed);
        assert_eq!(
            count_rows(&pool, "scarlett_messages", "thread_id", THREAD).await?,
            2
        );
        Ok(())
    })
    .await
}
