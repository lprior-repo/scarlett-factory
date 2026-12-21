use super::*;
use scarlett_runtime::pg::agent_turn_admission::{
    ClaimOutcome, Settlement, begin_effect, claim_next_turn, settle_admission_turn,
};
use scarlett_runtime::pg::scarlett_memory::{NewMessage, Order};
use serde_json::json;

#[tokio::test]
#[ignore = "requires disposable PostgreSQL lab: SCARLETT_PG_WORKFLOW_DISPOSABLE_DB=yes + SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn terminal_replay_diverges_on_each_fingerprint_field_alone()
-> Result<(), Box<dyn Error + Send + Sync>> {
    with_scratch(|pool, _options| async move {
        const THREAD: &str = "replay-divergence";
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

        let settle_with = |detail: serde_json::Value,
                           user_id: &'static str,
                           assistant_id: &'static str,
                           user_body: &'static str,
                           assistant_body: &'static str,
                           user_ts: &'static str,
                           assistant_ts: &'static str| async {
            settle_admission_turn(
                &pool,
                RESOURCE,
                THREAD,
                &permission,
                &Settlement::Completed {
                    detail,
                    user: NewMessage {
                        id: user_id,
                        thread_id: THREAD,
                        resource_id: RESOURCE,
                        role: "user",
                        content: user_body,
                        created_at: Some(user_ts),
                    },
                    assistant: NewMessage {
                        id: assistant_id,
                        thread_id: THREAD,
                        resource_id: RESOURCE,
                        role: "assistant",
                        content: assistant_body,
                        created_at: Some(assistant_ts),
                    },
                },
            )
            .await
        };

        let base_detail = json!({"status": "ok", "extra": true});
        let settled = settle_with(
            base_detail.clone(),
            "msg-rd-user",
            "msg-rd-assistant",
            v2_text_body("rd prompt"),
            v2_text_body("rd answer"),
            "2026-12-16T10:00:00.000Z",
            "2026-12-16T10:00:01.000Z",
        )
        .await?;
        assert!(!settled.already_settled);
        assert_eq!(settled.state, AdmissionState::Completed);

        // PostgreSQL jsonb equality ignores key order: a reordered detail is
        // the same receipt and replays.
        let reordered = settle_with(
            json!({"extra": true, "status": "ok"}),
            "msg-rd-user",
            "msg-rd-assistant",
            v2_text_body("rd prompt"),
            v2_text_body("rd answer"),
            "2026-12-16T10:00:00.000Z",
            "2026-12-16T10:00:01.000Z",
        )
        .await?;
        assert!(
            reordered.already_settled,
            "a jsonb-equivalent detail must replay"
        );

        // Each single-field divergence conflicts.
        let detail_diverged = settle_with(
            json!({"status": "ok", "extra": false}),
            "msg-rd-user",
            "msg-rd-assistant",
            v2_text_body("rd prompt"),
            v2_text_body("rd answer"),
            "2026-12-16T10:00:00.000Z",
            "2026-12-16T10:00:01.000Z",
        )
        .await;
        assert!(
            matches!(
                detail_diverged,
                Err(QueueAdmissionError::ConflictingSettlement)
            ),
            "a diverged detail value must conflict, got {detail_diverged:?}"
        );

        let id_diverged = settle_with(
            base_detail.clone(),
            "msg-rd-user-2",
            "msg-rd-assistant",
            v2_text_body("rd prompt"),
            v2_text_body("rd answer"),
            "2026-12-16T10:00:00.000Z",
            "2026-12-16T10:00:01.000Z",
        )
        .await;
        assert!(
            matches!(id_diverged, Err(QueueAdmissionError::ConflictingSettlement)),
            "a diverged row id must conflict, got {id_diverged:?}"
        );

        let assistant_id_diverged = settle_with(
            base_detail.clone(),
            "msg-rd-user",
            "msg-rd-assistant-2",
            v2_text_body("rd prompt"),
            v2_text_body("rd answer"),
            "2026-12-16T10:00:00.000Z",
            "2026-12-16T10:00:01.000Z",
        )
        .await;
        assert!(
            matches!(
                assistant_id_diverged,
                Err(QueueAdmissionError::ConflictingSettlement)
            ),
            "a diverged assistant row id must conflict, got {assistant_id_diverged:?}"
        );

        let body_diverged = settle_with(
            base_detail.clone(),
            "msg-rd-user",
            "msg-rd-assistant",
            v2_text_body("rd prompt"),
            v2_text_body("rd answer "),
            "2026-12-16T10:00:00.000Z",
            "2026-12-16T10:00:01.000Z",
        )
        .await;
        assert!(
            matches!(
                body_diverged,
                Err(QueueAdmissionError::ConflictingSettlement)
            ),
            "byte-different transcript bodies must conflict, got {body_diverged:?}"
        );

        let ts_diverged = settle_with(
            base_detail.clone(),
            "msg-rd-user",
            "msg-rd-assistant",
            v2_text_body("rd prompt"),
            v2_text_body("rd answer"),
            "2026-12-16T10:00:00.000Z",
            "2026-12-16T10:00:02.000Z",
        )
        .await;
        assert!(
            matches!(ts_diverged, Err(QueueAdmissionError::ConflictingSettlement)),
            "a diverged timestamp must conflict, got {ts_diverged:?}"
        );

        // The exact original receipt still replays and the transcript never grew.
        let exact = settle_with(
            base_detail,
            "msg-rd-user",
            "msg-rd-assistant",
            v2_text_body("rd prompt"),
            v2_text_body("rd answer"),
            "2026-12-16T10:00:00.000Z",
            "2026-12-16T10:00:01.000Z",
        )
        .await?;
        assert!(exact.already_settled);
        assert_eq!(
            scarlett_runtime::pg::scarlett_memory::count_messages(&pool, THREAD, RESOURCE).await?,
            2
        );
        let messages = scarlett_runtime::pg::scarlett_memory::list_messages(
            &pool,
            THREAD,
            RESOURCE,
            0,
            10,
            Order::Asc,
        )
        .await?;
        assert_eq!(messages.len(), 2);
        assert_eq!(messages[0]["id"], json!("msg-rd-user"));
        assert_eq!(messages[1]["id"], json!("msg-rd-assistant"));
        Ok(())
    })
    .await
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL lab: SCARLETT_PG_WORKFLOW_DISPOSABLE_DB=yes + SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn known_failed_settlement_writes_no_transcript_and_replays_idempotently()
-> Result<(), Box<dyn Error + Send + Sync>> {
    with_scratch(|pool, _options| async move {
        const THREAD: &str = "known-failed-delta";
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

        let thread_updated_before: String =
            sqlx::query_scalar("SELECT \"updatedAt\"::text FROM scarlett_threads WHERE id=$1")
                .bind(THREAD)
                .fetch_one(&pool)
                .await?;

        let detail = json!({"status": "failed", "reason": "provider"});
        let failed = settle_admission_turn(
            &pool,
            RESOURCE,
            THREAD,
            &permission,
            &Settlement::KnownFailed {
                detail: detail.clone(),
            },
        )
        .await?;
        assert_eq!(failed.state, AdmissionState::KnownFailed);
        assert!(!failed.already_settled);

        let thread_updated_after: String =
            sqlx::query_scalar("SELECT \"updatedAt\"::text FROM scarlett_threads WHERE id=$1")
                .bind(THREAD)
                .fetch_one(&pool)
                .await?;
        assert_eq!(
            thread_updated_before, thread_updated_after,
            "a known_failed settlement must not touch the thread row"
        );
        assert_eq!(
            scarlett_runtime::pg::scarlett_memory::count_messages(&pool, THREAD, RESOURCE).await?,
            0,
            "a known_failed settlement writes no transcript rows"
        );

        let replayed = settle_admission_turn(
            &pool,
            RESOURCE,
            THREAD,
            &permission,
            &Settlement::KnownFailed { detail },
        )
        .await?;
        assert!(
            replayed.already_settled,
            "an identical known_failed receipt must replay"
        );
        assert_eq!(replayed.state, AdmissionState::KnownFailed);
        assert_eq!(
            scarlett_runtime::pg::scarlett_memory::count_messages(&pool, THREAD, RESOURCE).await?,
            0,
            "the replayed known_failed receipt must add no transcript rows"
        );
        Ok(())
    })
    .await
}
