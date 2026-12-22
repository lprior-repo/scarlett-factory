use super::*;
use scarlett_runtime::pg::agent_turn_admission::{
    ClaimOutcome, Settlement, begin_effect, claim_next_turn, list_thread_admissions,
    settle_admission_turn, thread_admission_depth,
};
use scarlett_runtime::pg::scarlett_memory::NewMessage;
use serde_json::json;

#[tokio::test]
#[ignore = "requires disposable PostgreSQL lab: SCARLETT_PG_WORKFLOW_DISPOSABLE_DB=yes + SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn wrong_resource_denies_every_admission_surface() -> Result<(), Box<dyn Error + Send + Sync>>
{
    with_scratch(|pool, _options| async move {
        const THREAD: &str = "resource-scope";
        const RESOURCE: &str = "resource-alpha";
        const FOREIGN: &str = "resource-beta";
        scarlett_runtime::pg::scarlett_memory::ensure_thread(&pool, THREAD, RESOURCE).await?;
        let first = admit(&pool, THREAD, RESOURCE, json!({"turn": 1})).await?;

        expect_resource_mismatch(
            admit_turn(
                &pool,
                &AdmissionRequest {
                    thread_id: THREAD,
                    resource_id: FOREIGN,
                    payload: json!({"turn": 2}),
                    retry_key: None,
                },
            )
            .await,
            FOREIGN,
            RESOURCE,
        )?;

        expect_resource_mismatch(
            claim_next_turn(&pool, FOREIGN, THREAD, "owner-1", 600_000).await,
            FOREIGN,
            RESOURCE,
        )?;

        expect_resource_mismatch(
            list_thread_admissions(&pool, FOREIGN, THREAD, 0, 256).await,
            FOREIGN,
            RESOURCE,
        )?;

        expect_resource_mismatch(
            read_admission(&pool, FOREIGN, THREAD, &first.admission_id).await,
            FOREIGN,
            RESOURCE,
        )?;

        expect_resource_mismatch(
            begin_effect(
                &pool,
                FOREIGN,
                THREAD,
                &first.admission_id,
                1,
                "owner-1",
                600_000,
            )
            .await,
            FOREIGN,
            RESOURCE,
        )?;

        expect_resource_mismatch(
            thread_admission_depth(&pool, FOREIGN, THREAD).await,
            FOREIGN,
            RESOURCE,
        )?;

        // A properly fenced admission on the owning resource must still refuse
        // a settlement attempt presented under the wrong resource.
        let claimed = claim_next_turn(&pool, RESOURCE, THREAD, "owner-1", 600_000).await?;
        let ClaimOutcome::Claimed(_, _) = claimed else {
            return Err(io::Error::other(format!("expected Claimed, got {claimed:?}")).into());
        };
        let permission = begin_effect(
            &pool,
            RESOURCE,
            THREAD,
            &first.admission_id,
            1,
            "owner-1",
            600_000,
        )
        .await?;
        // The settlement fence compares the permission's own resource binding
        // against the presented resource, so a foreign resource fails closed.
        let foreign_settle = settle_admission_turn(
            &pool,
            FOREIGN,
            THREAD,
            &permission,
            &Settlement::Completed {
                detail: json!({"status": "ok"}),
                user: NewMessage {
                    id: "msg-rs-user",
                    thread_id: THREAD,
                    resource_id: RESOURCE,
                    role: "user",
                    content: v2_text_body("prompt"),
                    created_at: Some("2026-12-16T13:00:00.000Z"),
                },
                assistant: NewMessage {
                    id: "msg-rs",
                    thread_id: THREAD,
                    resource_id: RESOURCE,
                    role: "assistant",
                    content: v2_text_body("ok"),
                    created_at: Some("2026-12-16T13:00:01.000Z"),
                },
            },
        )
        .await;
        assert!(
            matches!(foreign_settle, Err(QueueAdmissionError::AdmissionNotFound)),
            "settlement under a foreign resource must fail closed, got {foreign_settle:?}"
        );

        // Rejection must be side-effect free: the foreign admit above must not
        // add a hidden row, and the foreign settlement must not settle this
        // owner-scoped admission or append either transcript message.
        let owner_rows = list_thread_admissions(&pool, RESOURCE, THREAD, 0, 256).await?;
        assert_eq!(owner_rows.len(), 1, "foreign admission must not add a row");
        assert_eq!(owner_rows[0].admission_id, first.admission_id);
        assert_eq!(owner_rows[0].resource_id, RESOURCE);
        assert_eq!(owner_rows[0].state, AdmissionState::EffectStarted);
        assert!(owner_rows[0].settled_at.is_none());
        assert!(owner_rows[0].outcome_detail.is_none());
        let message_count: i64 =
            sqlx::query_scalar("SELECT count(*) FROM scarlett_messages WHERE thread_id = $1")
                .bind(THREAD)
                .fetch_one(&pool)
                .await?;
        assert_eq!(
            message_count, 0,
            "foreign settlement must append no messages"
        );

        let missing_thread = admit_turn(
            &pool,
            &AdmissionRequest {
                thread_id: "no-such-thread",
                resource_id: RESOURCE,
                payload: json!({"turn": 3}),
                retry_key: None,
            },
        )
        .await;
        assert!(
            matches!(missing_thread, Err(QueueAdmissionError::ThreadNotFound)),
            "admitting against a missing thread must fail closed, got {missing_thread:?}"
        );
        Ok(())
    })
    .await
}
