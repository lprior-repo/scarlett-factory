use super::*;
use mastra_pg::agent_turn_admission::{
    ClaimOutcome, SettlementOutcome, begin_effect, claim_next_turn, settle_admission_turn,
};
use mastra_pg::mastra_memory::{MemoryError, NewMessage, Order};
use serde_json::json;

#[tokio::test]
#[ignore = "requires disposable PostgreSQL lab: SCARLETT_PG_WORKFLOW_DISPOSABLE_DB=yes + SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn invalid_transcript_rolls_back_settlement_then_valid_append_settles_idempotently()
-> Result<(), Box<dyn Error + Send + Sync>> {
    with_scratch(|pool, _options| async move {
        const THREAD: &str = "settle-rollback";
        const RESOURCE: &str = "resource-alpha";
        mastra_memory::ensure_thread(&pool, THREAD, RESOURCE).await?;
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
        let detail = json!({"status": "ok"});
        let outcome = SettlementOutcome::Completed {
            detail: detail.clone(),
        };

        // Invalid transcript JSON: the settlement row is written, then the
        // append cast fails and the whole transaction rolls back.
        let broken = settle_admission_turn(
            &pool,
            RESOURCE,
            THREAD,
            &permission,
            &outcome,
            &[NewMessage {
                id: "msg-broken",
                thread_id: THREAD,
                resource_id: RESOURCE,
                role: "assistant",
                content: "{not valid json",
                created_at: None,
            }],
            None,
        )
        .await;
        let Err(QueueAdmissionError::TranscriptAppend { source }) = broken else {
            return Err(io::Error::other(format!(
                "invalid transcript must fail the settle, got {broken:?}"
            ))
            .into());
        };
        assert!(
            matches!(source, MemoryError::Database(_)),
            "a json cast failure must surface as a database transcript failure, got {source:?}"
        );
        assert_settlement_rolled_back(&pool, THREAD, RESOURCE, &admitted.admission_id, 0).await?;

        // An own-scope write collision: the first transcript message inserts,
        // the second collides with an existing same-thread DB message id and
        // the whole settlement must roll back - no committed settlement, no
        // partially inserted first message.
        let seeded = NewMessage {
            id: "msg-seeded",
            thread_id: THREAD,
            resource_id: RESOURCE,
            role: "assistant",
            content: r#"{"text":"already here"}"#,
            created_at: None,
        };
        mastra_memory::save_messages(&pool, &[seeded]).await?;
        assert_eq!(
            mastra_memory::count_messages(&pool, THREAD, RESOURCE).await?,
            1
        );

        let collision = settle_admission_turn(
            &pool,
            RESOURCE,
            THREAD,
            &permission,
            &outcome,
            &[
                NewMessage {
                    id: "msg-first",
                    thread_id: THREAD,
                    resource_id: RESOURCE,
                    role: "assistant",
                    content: r#"{"text":"first lands"}"#,
                    created_at: None,
                },
                NewMessage {
                    id: "msg-seeded",
                    thread_id: THREAD,
                    resource_id: RESOURCE,
                    role: "assistant",
                    content: r#"{"text":"collision"}"#,
                    created_at: None,
                },
            ],
            None,
        )
        .await;
        let Err(QueueAdmissionError::TranscriptAppend { source }) = collision else {
            return Err(io::Error::other(format!(
                "a DB id collision must fail the settle, got {collision:?}"
            ))
            .into());
        };
        assert!(
            matches!(source, MemoryError::MessageScope),
            "an existing same-thread message id must fail as a message scope error, got {source:?}"
        );
        assert_settlement_rolled_back(&pool, THREAD, RESOURCE, &admitted.admission_id, 1).await?;
        let after_collision =
            mastra_memory::list_messages(&pool, THREAD, RESOURCE, 0, 10, Order::Asc).await?;
        assert_eq!(
            after_collision.len(),
            1,
            "only the seeded message may survive the rollback"
        );
        assert_eq!(
            after_collision[0]["id"],
            json!("msg-seeded"),
            "msg-first must never commit"
        );

        // A stale generation after a forced bump must fail the settlement fence.
        sqlx::query(
            "UPDATE mastra_agent_turn_admissions SET generation = 5 WHERE admission_id = $1",
        )
        .bind(&admitted.admission_id)
        .execute(&pool)
        .await?;
        let stale =
            settle_admission_turn(&pool, RESOURCE, THREAD, &permission, &outcome, &[], None).await;
        let Err(QueueAdmissionError::StaleSettlement { expected, found }) = stale else {
            return Err(
                io::Error::other(format!("expected StaleSettlement, got {stale:?}")).into(),
            );
        };
        assert_eq!(expected, 1);
        assert_eq!(found, 5);
        sqlx::query(
            "UPDATE mastra_agent_turn_admissions SET generation = 1 WHERE admission_id = $1",
        )
        .bind(&admitted.admission_id)
        .execute(&pool)
        .await?;

        // The oversized outcome detail is rejected before any transaction opens.
        let oversized = settle_admission_turn(
            &pool,
            RESOURCE,
            THREAD,
            &permission,
            &SettlementOutcome::Completed {
                detail: json!({"blob": "d".repeat(20_000)}),
            },
            &[],
            None,
        )
        .await;
        assert!(
            matches!(oversized, Err(QueueAdmissionError::DetailTooLarge)),
            "an oversized detail must be rejected, got {oversized:?}"
        );

        // The valid append settles.
        let settled = settle_admission_turn(
            &pool,
            RESOURCE,
            THREAD,
            &permission,
            &outcome,
            &[NewMessage {
                id: "msg-ok",
                thread_id: THREAD,
                resource_id: RESOURCE,
                role: "assistant",
                content: r#"{"text":"done"}"#,
                created_at: None,
            }],
            None,
        )
        .await?;
        assert_eq!(settled.admission_id, admitted.admission_id);
        assert_eq!(settled.state, AdmissionState::Completed);
        assert!(!settled.already_settled);
        assert_eq!(
            mastra_memory::count_messages(&pool, THREAD, RESOURCE).await?,
            2
        );

        // Retrying with the identical outcome is idempotent.
        let retried = settle_admission_turn(
            &pool,
            RESOURCE,
            THREAD,
            &permission,
            &outcome,
            &[NewMessage {
                id: "msg-ok",
                thread_id: THREAD,
                resource_id: RESOURCE,
                role: "assistant",
                content: r#"{"text":"done"}"#,
                created_at: None,
            }],
            None,
        )
        .await?;
        assert!(retried.already_settled);
        assert_eq!(retried.state, AdmissionState::Completed);
        assert_eq!(
            mastra_memory::count_messages(&pool, THREAD, RESOURCE).await?,
            2
        );

        // A conflicting outcome on a settled admission is refused.
        let conflict = settle_admission_turn(
            &pool,
            RESOURCE,
            THREAD,
            &permission,
            &SettlementOutcome::KnownFailed {
                detail: json!({"status": "failed"}),
            },
            &[],
            None,
        )
        .await;
        assert!(
            matches!(conflict, Err(QueueAdmissionError::ConflictingSettlement)),
            "a conflicting outcome on a settled admission must be refused, got {conflict:?}"
        );

        // The receipt detail is visible through the redacted read surface.
        let read = read_admission(&pool, RESOURCE, THREAD, &admitted.admission_id)
            .await?
            .ok_or_else(|| io::Error::other("admission vanished after settle"))?;
        assert_eq!(read.state, AdmissionState::Completed);
        assert!(read.settled_at.is_some());
        assert_eq!(read.outcome_detail, Some(detail));
        Ok(())
    })
    .await
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL lab: SCARLETT_PG_WORKFLOW_DISPOSABLE_DB=yes + SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn cross_thread_settlement_append_fails_rolls_back_then_own_scope_settles()
-> Result<(), Box<dyn Error + Send + Sync>> {
    with_scratch(|pool, _options| async move {
        const THREAD: &str = "cross-thread-settle";
        const RESOURCE: &str = "resource-alpha";
        const FOREIGN_THREAD: &str = "foreign-thread";
        const FOREIGN_RESOURCE: &str = "resource-beta";
        mastra_memory::ensure_thread(&pool, THREAD, RESOURCE).await?;
        mastra_memory::ensure_thread(&pool, FOREIGN_THREAD, FOREIGN_RESOURCE).await?;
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

        // A settlement whose transcript message binds to another real thread
        // must fail and roll back, not land the turn in the foreign thread.
        let cross = settle_admission_turn(
            &pool,
            RESOURCE,
            THREAD,
            &permission,
            &SettlementOutcome::Completed {
                detail: json!({"status": "ok"}),
            },
            &[NewMessage {
                id: "msg-cross",
                thread_id: FOREIGN_THREAD,
                resource_id: FOREIGN_RESOURCE,
                role: "assistant",
                content: r#"{"text":"landed elsewhere"}"#,
                created_at: None,
            }],
            None,
        )
        .await;
        let Err(QueueAdmissionError::TranscriptAppend { source }) = cross else {
            return Err(io::Error::other(format!(
                "cross-thread settlement append must fail, got {cross:?}"
            ))
            .into());
        };
        assert!(
            matches!(source, MemoryError::MessageScope),
            "a foreign-thread message must be rejected by write scope, got {source:?}"
        );
        assert_settlement_rolled_back(&pool, THREAD, RESOURCE, &admitted.admission_id, 0).await?;
        assert_eq!(
            mastra_memory::count_messages(&pool, FOREIGN_THREAD, FOREIGN_RESOURCE).await?,
            0,
            "the foreign thread transcript must stay untouched"
        );

        // The own-scope settlement then succeeds and lands exactly one message.
        let settled = settle_admission_turn(
            &pool,
            RESOURCE,
            THREAD,
            &permission,
            &SettlementOutcome::Completed {
                detail: json!({"status": "ok"}),
            },
            &[NewMessage {
                id: "msg-own",
                thread_id: THREAD,
                resource_id: RESOURCE,
                role: "assistant",
                content: r#"{"text":"own scope"}"#,
                created_at: None,
            }],
            None,
        )
        .await?;
        assert_eq!(settled.state, AdmissionState::Completed);
        assert!(!settled.already_settled);
        assert_eq!(
            mastra_memory::count_messages(&pool, THREAD, RESOURCE).await?,
            1
        );
        assert_eq!(
            mastra_memory::count_messages(&pool, FOREIGN_THREAD, FOREIGN_RESOURCE).await?,
            0
        );
        let messages =
            mastra_memory::list_messages(&pool, THREAD, RESOURCE, 0, 10, Order::Asc).await?;
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0]["id"], json!("msg-own"));
        assert_eq!(messages[0]["content"], json!({"text": "own scope"}));
        Ok(())
    })
    .await
}
