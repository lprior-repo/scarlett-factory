use super::*;
use scarlett_runtime::pg::agent_turn_admission::{
    ClaimOutcome, Settlement, begin_effect, claim_next_turn, settle_admission_turn,
    thread_admission_depth,
};
use scarlett_runtime::pg::scarlett_memory::{self, NewMessage};
use serde_json::json;

#[tokio::test]
#[ignore = "requires disposable PostgreSQL lab: SCARLETT_PG_WORKFLOW_DISPOSABLE_DB=yes + SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn held_effect_blocks_successor_before_and_after_expiry_across_fresh_pools()
-> Result<(), Box<dyn Error + Send + Sync>> {
    with_scratch(|pool, options| async move {
        const THREAD: &str = "held-effect";
        const RESOURCE: &str = "resource-alpha";
        scarlett_runtime::pg::scarlett_memory::ensure_thread(&pool, THREAD, RESOURCE).await?;
        let first = admit(&pool, THREAD, RESOURCE, json!({"turn": 1})).await?;
        let claimed = claim_next_turn(&pool, RESOURCE, THREAD, "owner-1", 600_000).await?;
        let ClaimOutcome::Claimed(_, _) = claimed else {
            return Err(io::Error::other(format!("expected Claimed, got {claimed:?}")).into());
        };
        let permission = begin_effect(&pool, RESOURCE, THREAD, &first.admission_id, 1, "owner-1", 600_000).await?;

        let second_id = admit(&pool, THREAD, RESOURCE, json!({"turn": 2})).await?.admission_id;

        let in_flight = claim_next_turn(&pool, RESOURCE, THREAD, "owner-2", 600_000).await?;
        let ClaimOutcome::EffectInFlight(row) = in_flight else {
            return Err(io::Error::other(format!("expected EffectInFlight, got {in_flight:?}")).into());
        };
        assert_eq!(row.admission_id, first.admission_id);
        assert_eq!(row.state, AdmissionState::EffectStarted);

        // A forged effect token must fail the settlement fence before anything
        // is written; restore the real token so the expiry path stays valid.
        let real_token: Option<String> = sqlx::query_scalar(
            "SELECT effect_token FROM scarlett_agent_turn_admissions WHERE admission_id = $1",
        )
        .bind(&first.admission_id)
        .fetch_optional(&pool)
        .await?;
        let real_token = real_token.ok_or_else(|| io::Error::other("effect token missing server-side"))?;
        sqlx::query("UPDATE scarlett_agent_turn_admissions SET effect_token = 'forged-token' WHERE admission_id = $1")
            .bind(&first.admission_id)
            .execute(&pool)
            .await?;
        let forged_settle = settle_admission_turn(
            &pool,
            RESOURCE,
            THREAD,
            &permission,
            &Settlement::Completed {
                detail: json!({"status": "ok"}),
                user: NewMessage {
                    id: "msg-forged-user",
                    thread_id: THREAD,
                    resource_id: RESOURCE,
                    role: "user",
                    content: v2_text_body("prompt"),
                    created_at: Some("2026-12-16T12:00:00.000Z"),
                },
                assistant: NewMessage {
                    id: "msg-forged",
                    thread_id: THREAD,
                    resource_id: RESOURCE,
                    role: "assistant",
                    content: v2_text_body("forged"),
                    created_at: Some("2026-12-16T12:00:01.000Z"),
                },
            },
        )
        .await;
        assert!(
            matches!(forged_settle, Err(QueueAdmissionError::EffectTokenMismatch)),
            "a forged effect token must fail the settlement fence, got {forged_settle:?}"
        );
        sqlx::query("UPDATE scarlett_agent_turn_admissions SET effect_token = $2 WHERE admission_id = $1")
            .bind(&first.admission_id)
            .bind(&real_token)
            .execute(&pool)
            .await?;

        // A completely fresh pool must see the same durable state.
        let fresh_pool = super::queue_pool_options()
            .max_connections(2)
            .connect_with(options)
            .await?;
        expire_effect_lease(&fresh_pool, &first.admission_id).await?;

        let blocked = claim_next_turn(&fresh_pool, RESOURCE, THREAD, "owner-2", 600_000).await?;
        let ClaimOutcome::Blocked(row) = blocked else {
            return Err(io::Error::other(format!("expected Blocked, got {blocked:?}")).into());
        };
        assert_eq!(row.admission_id, first.admission_id);
        assert_eq!(row.state, AdmissionState::OutcomeUnknown, "an expired effect must convert inline to outcome_unknown");

        let blocked_again = claim_next_turn(&fresh_pool, RESOURCE, THREAD, "owner-3", 600_000).await?;
        let ClaimOutcome::Blocked(row) = blocked_again else {
            return Err(io::Error::other(format!("expected Blocked again, got {blocked_again:?}")).into());
        };
        assert_eq!(row.admission_id, first.admission_id, "the unknown head must stay blocked across claims");
        assert_eq!(row.state, AdmissionState::OutcomeUnknown);

        assert_eq!(thread_admission_depth(&fresh_pool, RESOURCE, THREAD).await?, 2);
        let successor = read_admission(&fresh_pool, RESOURCE, THREAD, &second_id)
            .await?
            .ok_or_else(|| io::Error::other("successor admission vanished"))?;
        assert_eq!(successor.state, AdmissionState::Queued);

        // Even an exact same-content completion from the expired effect owner
        // cannot become a terminal result after a fresh pool has fenced the
        // attempt as outcome_unknown. Replaying those same bytes stays fenced;
        // a stale worker must never race a new result into the transcript.
        let stale_completion = Settlement::Completed {
            detail: json!({"status": "ok"}),
            user: NewMessage {
                id: "msg-dt-u",
                thread_id: THREAD,
                resource_id: RESOURCE,
                role: "user",
                content: v2_text_body("takeover prompt"),
                created_at: Some("2026-12-16T11:00:00.000Z"),
            },
            assistant: NewMessage {
                id: "msg-dt-a",
                thread_id: THREAD,
                resource_id: RESOURCE,
                role: "assistant",
                content: v2_text_body("takeover answer"),
                created_at: Some("2026-12-16T11:00:01.000Z"),
            },
        };
        let stale_settle = settle_admission_turn(
            &fresh_pool,
            RESOURCE,
            THREAD,
            &permission,
            &stale_completion,
        )
        .await;
        let Err(QueueAdmissionError::NotClaimed { state }) = stale_settle else {
            return Err(io::Error::other(format!("expected NotClaimed, got {stale_settle:?}")).into());
        };
        assert_eq!(state, AdmissionState::OutcomeUnknown);

        // A retry with byte-for-byte identical content is rejected too: the
        // outcome_unknown receipt is not proof that this completion happened.
        let same_content_retry = settle_admission_turn(
            &fresh_pool,
            RESOURCE,
            THREAD,
            &permission,
            &stale_completion,
        )
        .await;
        let Err(QueueAdmissionError::NotClaimed { state }) = same_content_retry else {
            return Err(io::Error::other(format!(
                "expected same-content retry to remain NotClaimed, got {same_content_retry:?}"
            ))
            .into());
        };
        assert_eq!(state, AdmissionState::OutcomeUnknown);

        // The read projection must not make an unresolved effect look like a
        // committed terminal receipt, even after identical stale retries.
        let unknown = read_admission(&fresh_pool, RESOURCE, THREAD, &first.admission_id)
            .await?
            .ok_or_else(|| io::Error::other("unknown admission vanished"))?;
        assert_eq!(unknown.state, AdmissionState::OutcomeUnknown);
        assert!(
            unknown.settled_at.is_none(),
            "outcome_unknown is not settled"
        );
        assert!(
            unknown.outcome_detail.is_none(),
            "outcome_unknown has no terminal detail"
        );
        assert_eq!(scarlett_memory::count_messages(&fresh_pool, THREAD, RESOURCE).await?, 0);
        fresh_pool.close().await;
        Ok(())
    })
    .await
}
