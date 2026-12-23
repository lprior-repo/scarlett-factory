use super::*;
use scarlett_runtime::pg::agent_turn_admission::{
    ClaimOutcome, Settlement, begin_effect, claim_next_turn, settle_admission_turn,
    thread_admission_depth,
};
use scarlett_runtime::pg::scarlett_memory::{MemoryError, NewMessage, Order};
use serde_json::{Value, json};

#[tokio::test]
#[ignore = "requires disposable PostgreSQL lab: SCARLETT_PG_WORKFLOW_DISPOSABLE_DB=yes + SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn invalid_transcript_rolls_back_settlement_then_valid_append_settles_idempotently()
-> Result<(), Box<dyn Error + Send + Sync>> {
    with_scratch(|pool, _options| async move {
        const THREAD: &str = "settle-rollback";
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
        let detail = json!({"status": "ok"});
        let ts_user = "2026-12-16T10:00:00.000Z";
        let ts_assistant = "2026-12-16T10:00:01.000Z";
        let completion =
            |detail: Value,
             user_id: &'static str,
             assistant_id: &'static str,
             user_content: &'static str,
             assistant_content: &'static str| Settlement::Completed {
                detail,
                user: NewMessage {
                    id: user_id,
                    thread_id: THREAD,
                    resource_id: RESOURCE,
                    role: "user",
                    content: user_content,
                    created_at: Some(ts_user),
                },
                assistant: NewMessage {
                    id: assistant_id,
                    thread_id: THREAD,
                    resource_id: RESOURCE,
                    role: "assistant",
                    content: assistant_content,
                    created_at: Some(ts_assistant),
                },
            };

        // Invalid transcript JSON: the settlement row is written, then the
        // append cast fails and the whole transaction rolls back.
        let broken = settle_admission_turn(
            &pool,
            RESOURCE,
            THREAD,
            &permission,
            &completion(
                detail.clone(),
                "msg-broken-user",
                "msg-broken",
                r#"{"type":"text","text":"prompt"}"#,
                "{not valid json",
            ),
        )
        .await;
        // Strict pre-validation rejects the malformed assistant body before
        // any row is written, and the transaction stays clean.
        let Err(QueueAdmissionError::TranscriptAppend { source }) = broken else {
            return Err(io::Error::other(format!(
                "invalid transcript must fail the settle, got {broken:?}"
            ))
            .into());
        };
        assert!(
            matches!(source, MemoryError::TranscriptFormat(_)),
            "a malformed v2 body must fail strict transcript validation, got {source:?}"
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
            content: v2_text_body("already here"),
            created_at: None,
        };
        scarlett_runtime::pg::scarlett_memory::save_messages(&pool, &[seeded]).await?;
        assert_eq!(
            scarlett_runtime::pg::scarlett_memory::count_messages(&pool, THREAD, RESOURCE).await?,
            1
        );

        let collision = settle_admission_turn(
            &pool,
            RESOURCE,
            THREAD,
            &permission,
            &completion(
                detail.clone(),
                "msg-first",
                "msg-seeded",
                v2_text_body("first lands"),
                v2_text_body("collision"),
            ),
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
        let after_collision = scarlett_runtime::pg::scarlett_memory::list_messages(
            &pool,
            THREAD,
            RESOURCE,
            0,
            10,
            Order::Asc,
        )
        .await?;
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
            "UPDATE scarlett_agent_turn_admissions SET generation = 5 WHERE admission_id = $1",
        )
        .bind(&admitted.admission_id)
        .execute(&pool)
        .await?;
        let stale = settle_admission_turn(
            &pool,
            RESOURCE,
            THREAD,
            &permission,
            &completion(
                detail.clone(),
                "msg-stale-user",
                "msg-stale-assistant",
                v2_text_body("stale prompt"),
                v2_text_body("stale answer"),
            ),
        )
        .await;
        let Err(QueueAdmissionError::StaleSettlement { expected, found }) = stale else {
            return Err(
                io::Error::other(format!("expected StaleSettlement, got {stale:?}")).into(),
            );
        };
        assert_eq!(expected, 1);
        assert_eq!(found, 5);
        sqlx::query(
            "UPDATE scarlett_agent_turn_admissions SET generation = 1 WHERE admission_id = $1",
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
            &completion(
                json!({"blob": "d".repeat(20_000)}),
                "msg-big-user",
                "msg-big-assistant",
                v2_text_body("big prompt"),
                v2_text_body("big answer"),
            ),
        )
        .await;
        assert!(
            matches!(oversized, Err(QueueAdmissionError::DetailTooLarge)),
            "an oversized detail must be rejected, got {oversized:?}"
        );

        // The valid append settles: the seeded message plus the exact pair.
        let settled = settle_admission_turn(
            &pool,
            RESOURCE,
            THREAD,
            &permission,
            &completion(
                detail.clone(),
                "msg-ok-user",
                "msg-ok",
                v2_text_body("prompt ok"),
                v2_text_body("done"),
            ),
        )
        .await?;
        assert_eq!(settled.admission_id, admitted.admission_id);
        assert_eq!(settled.state, AdmissionState::Completed);
        assert!(!settled.already_settled);
        assert_eq!(
            scarlett_runtime::pg::scarlett_memory::count_messages(&pool, THREAD, RESOURCE).await?,
            3
        );
        // The stored parts are exactly the strict v2 text shape the writer
        // emitted, not a drift-prone re-encoding.
        let ok_user: serde_json::Value = sqlx::query_scalar(
            "SELECT content::json FROM scarlett_messages WHERE id='msg-ok-user'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(ok_user["format"], json!(2));
        assert_eq!(ok_user["content"], json!("prompt ok"));
        assert_eq!(ok_user["parts"][0]["text"], json!("prompt ok"));
        let ok_assistant: serde_json::Value =
            sqlx::query_scalar("SELECT content::json FROM scarlett_messages WHERE id='msg-ok'")
                .fetch_one(&pool)
                .await?;
        assert_eq!(ok_assistant["format"], json!(2));
        assert_eq!(ok_assistant["content"], json!("done"));
        assert_eq!(ok_assistant["parts"][0]["text"], json!("done"));

        // Retrying with the identical outcome is idempotent: same pair, same
        // fingerprint, no transcript delta.
        let retried = settle_admission_turn(
            &pool,
            RESOURCE,
            THREAD,
            &permission,
            &completion(
                detail.clone(),
                "msg-ok-user",
                "msg-ok",
                v2_text_body("prompt ok"),
                v2_text_body("done"),
            ),
        )
        .await?;
        assert!(retried.already_settled);
        assert_eq!(retried.state, AdmissionState::Completed);
        assert_eq!(
            scarlett_runtime::pg::scarlett_memory::count_messages(&pool, THREAD, RESOURCE).await?,
            3
        );

        // A conflicting outcome on a settled admission is refused.
        let conflict = settle_admission_turn(
            &pool,
            RESOURCE,
            THREAD,
            &permission,
            &Settlement::KnownFailed {
                detail: json!({"status": "failed"}),
            },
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
        scarlett_runtime::pg::scarlett_memory::ensure_thread(&pool, THREAD, RESOURCE).await?;
        scarlett_runtime::pg::scarlett_memory::ensure_thread(
            &pool,
            FOREIGN_THREAD,
            FOREIGN_RESOURCE,
        )
        .await?;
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
            &Settlement::Completed {
                detail: json!({"status": "ok"}),
                user: NewMessage {
                    id: "msg-cross",
                    thread_id: FOREIGN_THREAD,
                    resource_id: FOREIGN_RESOURCE,
                    role: "user",
                    content: v2_text_body("landed elsewhere"),
                    created_at: Some("2026-12-16T10:00:00.000Z"),
                },
                assistant: NewMessage {
                    id: "msg-cross-assistant",
                    thread_id: THREAD,
                    resource_id: RESOURCE,
                    role: "assistant",
                    content: v2_text_body("own"),
                    created_at: Some("2026-12-16T10:00:01.000Z"),
                },
            },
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
            scarlett_runtime::pg::scarlett_memory::count_messages(
                &pool,
                FOREIGN_THREAD,
                FOREIGN_RESOURCE
            )
            .await?,
            0,
            "the foreign thread transcript must stay untouched"
        );

        // The own-scope settlement then succeeds and lands the exact pair,
        // ordered by the explicit timestamps.
        let settled = settle_admission_turn(
            &pool,
            RESOURCE,
            THREAD,
            &permission,
            &Settlement::Completed {
                detail: json!({"status": "ok"}),
                user: NewMessage {
                    id: "msg-own-user",
                    thread_id: THREAD,
                    resource_id: RESOURCE,
                    role: "user",
                    content: v2_text_body("own prompt"),
                    created_at: Some("2026-12-16T10:00:00.000Z"),
                },
                assistant: NewMessage {
                    id: "msg-own",
                    thread_id: THREAD,
                    resource_id: RESOURCE,
                    role: "assistant",
                    content: v2_text_body("own scope"),
                    created_at: Some("2026-12-16T10:00:01.000Z"),
                },
            },
        )
        .await?;
        assert_eq!(settled.state, AdmissionState::Completed);
        assert!(!settled.already_settled);
        assert_eq!(
            scarlett_runtime::pg::scarlett_memory::count_messages(&pool, THREAD, RESOURCE).await?,
            2
        );
        assert_eq!(
            scarlett_runtime::pg::scarlett_memory::count_messages(
                &pool,
                FOREIGN_THREAD,
                FOREIGN_RESOURCE
            )
            .await?,
            0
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
        assert_eq!(messages[0]["id"], json!("msg-own-user"));
        assert_eq!(messages[0]["content"]["format"], json!(2));
        assert_eq!(messages[0]["content"]["content"], json!("own prompt"));
        assert_eq!(
            messages[0]["content"]["parts"][0]["text"],
            json!("own prompt")
        );
        assert_eq!(messages[1]["id"], json!("msg-own"));
        assert_eq!(messages[1]["content"]["format"], json!(2));
        assert_eq!(messages[1]["content"]["content"], json!("own scope"));
        assert_eq!(
            messages[1]["content"]["parts"][0]["text"],
            json!("own scope")
        );
        Ok(())
    })
    .await
}

/// Two identical settlements race on one live effect row. The thread-row
/// lock serializes them: the first commits the pair and the receipt, the
/// second replays the terminal receipt. Exactly one caller may see
/// already_settled=false, the pair must land once, and the slot must be
/// released exactly once.
#[tokio::test]
#[ignore = "requires disposable PostgreSQL lab: SCARLETT_PG_WORKFLOW_DISPOSABLE_DB=yes + SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn concurrent_identical_settlements_commit_exactly_one_pair()
-> Result<(), Box<dyn Error + Send + Sync>> {
    with_scratch(|pool, _options| async move {
        const THREAD: &str = "settle-concurrent";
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
        let settlement = Settlement::Completed {
            detail: json!({"status": "ok"}),
            user: NewMessage {
                id: "msg-conc-user",
                thread_id: THREAD,
                resource_id: RESOURCE,
                role: "user",
                content: v2_text_body("concurrent prompt"),
                created_at: Some("2026-12-16T10:00:00.000Z"),
            },
            assistant: NewMessage {
                id: "msg-conc",
                thread_id: THREAD,
                resource_id: RESOURCE,
                role: "assistant",
                content: v2_text_body("concurrent answer"),
                created_at: Some("2026-12-16T10:00:01.000Z"),
            },
        };
        let pool_a = pool.clone();
        let pool_b = pool.clone();
        let permission_a = permission.clone();
        let permission_b = permission.clone();
        let settlement_a = settlement.clone();
        let settlement_b = settlement.clone();
        let (first, second) = tokio::join!(
            settle_admission_turn(&pool_a, RESOURCE, THREAD, &permission_a, &settlement_a),
            settle_admission_turn(&pool_b, RESOURCE, THREAD, &permission_b, &settlement_b),
        );
        let first = first?;
        let second = second?;
        assert_eq!(first.state, AdmissionState::Completed);
        assert_eq!(second.state, AdmissionState::Completed);
        let fresh = usize::from(!first.already_settled) + usize::from(!second.already_settled);
        assert_eq!(
            fresh, 1,
            "exactly one concurrent settle may commit as fresh"
        );
        assert_eq!(
            scarlett_runtime::pg::scarlett_memory::count_messages(&pool, THREAD, RESOURCE).await?,
            2,
            "the racing settlements must append the pair exactly once"
        );
        assert_eq!(
            thread_admission_depth(&pool, RESOURCE, THREAD).await?,
            0,
            "a completed admission must release its slot exactly once"
        );
        let read = read_admission(&pool, RESOURCE, THREAD, &admitted.admission_id)
            .await?
            .ok_or_else(|| io::Error::other("admission vanished after concurrent settle"))?;
        assert_eq!(read.state, AdmissionState::Completed);
        assert!(read.settled_at.is_some());
        Ok(())
    })
    .await
}
