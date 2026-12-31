use super::*;
use scarlett_runtime::pg::agent_turn_admission::{
    ClaimOutcome, Settlement, begin_effect, claim_next_turn, settle_admission_turn,
};
use scarlett_runtime::pg::memory_threads::delete_thread;
use scarlett_runtime::pg::scarlett_memory::NewMessage;
use serde_json::json;

#[tokio::test]
#[ignore = "requires disposable PostgreSQL lab: SCARLETT_PG_WORKFLOW_DISPOSABLE_DB=yes + SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn thread_deletion_cascades_all_admission_rows() -> Result<(), Box<dyn Error + Send + Sync>> {
    with_scratch(|pool, _options| async move {
        const THREAD: &str = "transfer-deleted";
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
        let settled = settle_admission_turn(
            &pool,
            RESOURCE,
            THREAD,
            &permission,
            &Settlement::Completed {
                detail: json!({"status": "ok"}),
                user: NewMessage {
                    id: "msg-td-u",
                    thread_id: THREAD,
                    resource_id: RESOURCE,
                    role: "user",
                    content: v2_text_body("td prompt"),
                    created_at: Some("2026-12-16T10:00:00.000Z"),
                },
                assistant: NewMessage {
                    id: "msg-td-a",
                    thread_id: THREAD,
                    resource_id: RESOURCE,
                    role: "assistant",
                    content: v2_text_body("td answer"),
                    created_at: Some("2026-12-16T10:00:01.000Z"),
                },
            },
        )
        .await?;
        assert!(!settled.already_settled);
        // A second queued turn settles as well: the mutation guard only
        // releases a thread deletion once every admission row is terminal.
        let second = admit(&pool, THREAD, RESOURCE, json!({"turn": 2})).await?;
        let second_claimed = claim_next_turn(&pool, RESOURCE, THREAD, "owner-td2", 600_000).await?;
        let ClaimOutcome::Claimed(_, _) = second_claimed else {
            return Err(io::Error::other(format!(
                "expected Claimed for turn 2, got {second_claimed:?}"
            ))
            .into());
        };
        let second_permission = begin_effect(
            &pool,
            RESOURCE,
            THREAD,
            &second.admission_id,
            1,
            "owner-td2",
            600_000,
        )
        .await?;
        let second_settled = settle_admission_turn(
            &pool,
            RESOURCE,
            THREAD,
            &second_permission,
            &Settlement::Completed {
                detail: json!({"status": "ok2"}),
                user: NewMessage {
                    id: "msg-td2-u",
                    thread_id: THREAD,
                    resource_id: RESOURCE,
                    role: "user",
                    content: v2_text_body("td2 prompt"),
                    created_at: Some("2026-12-16T10:00:02.000Z"),
                },
                assistant: NewMessage {
                    id: "msg-td2-a",
                    thread_id: THREAD,
                    resource_id: RESOURCE,
                    role: "assistant",
                    content: v2_text_body("td2 answer"),
                    created_at: Some("2026-12-16T10:00:03.000Z"),
                },
            },
        )
        .await?;
        assert!(!second_settled.already_settled);

        delete_thread(&pool, THREAD).await?;
        let remaining: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM scarlett_agent_turn_admissions WHERE thread_id=$1",
        )
        .bind(THREAD)
        .fetch_one(&pool)
        .await?;
        assert_eq!(
            remaining, 0,
            "thread deletion must cascade every admission row"
        );
        let messages: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM scarlett_messages WHERE thread_id=$1")
                .bind(THREAD)
                .fetch_one(&pool)
                .await?;
        assert_eq!(messages, 0);
        Ok(())
    })
    .await
}
