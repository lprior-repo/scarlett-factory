use super::*;
use scarlett_runtime::pg::agent_turn_admission::{
    ClaimOutcome, MAX_ACTIVE_DEPTH, Settlement, begin_effect, claim_next_turn,
    settle_admission_turn, thread_admission_depth,
};
use scarlett_runtime::pg::scarlett_memory::NewMessage;
use serde_json::json;

#[tokio::test]
#[ignore = "requires disposable PostgreSQL lab: SCARLETT_PG_WORKFLOW_DISPOSABLE_DB=yes + SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn capacity_boundary_admits_through_max_depth_then_blocks_overflow()
-> Result<(), Box<dyn Error + Send + Sync>> {
    with_scratch(|pool, _options| async move {
        const THREAD: &str = "capacity";
        const RESOURCE: &str = "resource-alpha";
        scarlett_runtime::pg::scarlett_memory::ensure_thread(&pool, THREAD, RESOURCE).await?;

        for turn in 1..=MAX_ACTIVE_DEPTH {
            let admitted = admit(&pool, THREAD, RESOURCE, json!({"turn": turn})).await?;
            assert_eq!(admitted.seq, turn);
        }
        assert_eq!(
            thread_admission_depth(&pool, RESOURCE, THREAD).await?,
            MAX_ACTIVE_DEPTH
        );

        let overflow = admit_turn(
            &pool,
            &AdmissionRequest {
                thread_id: THREAD,
                resource_id: RESOURCE,
                payload: json!({"turn": MAX_ACTIVE_DEPTH + 1}),
                retry_key: None,
            },
        )
        .await;
        let Err(QueueAdmissionError::QueueFull { capacity, depth }) = overflow else {
            return Err(io::Error::other(format!("expected QueueFull, got {overflow:?}")).into());
        };
        assert_eq!(capacity, MAX_ACTIVE_DEPTH);
        assert_eq!(depth, MAX_ACTIVE_DEPTH);

        // Settle the head to free exactly one slot, then admit again.
        let claimed = claim_next_turn(&pool, RESOURCE, THREAD, "owner-1", 600_000).await?;
        let ClaimOutcome::Claimed(head, _) = claimed else {
            return Err(io::Error::other(format!("expected Claimed, got {claimed:?}")).into());
        };
        assert_eq!(head.seq, 1);
        let permission = begin_effect(
            &pool,
            RESOURCE,
            THREAD,
            &head.admission_id,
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
                    id: "msg-cap-user",
                    thread_id: THREAD,
                    resource_id: RESOURCE,
                    role: "user",
                    content: v2_text_body("prompt"),
                    created_at: Some("2026-12-16T11:00:00.000Z"),
                },
                assistant: NewMessage {
                    id: "msg-cap-assistant",
                    thread_id: THREAD,
                    resource_id: RESOURCE,
                    role: "assistant",
                    content: v2_text_body("ok"),
                    created_at: Some("2026-12-16T11:00:01.000Z"),
                },
            },
        )
        .await?;
        assert_eq!(settled.state, AdmissionState::Completed);
        assert_eq!(
            thread_admission_depth(&pool, RESOURCE, THREAD).await?,
            MAX_ACTIVE_DEPTH - 1
        );

        let admitted = admit(
            &pool,
            THREAD,
            RESOURCE,
            json!({"turn": MAX_ACTIVE_DEPTH + 1}),
        )
        .await?;
        assert_eq!(admitted.seq, MAX_ACTIVE_DEPTH + 1);
        Ok(())
    })
    .await
}
