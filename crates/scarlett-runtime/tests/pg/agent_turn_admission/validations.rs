use super::*;
use scarlett_runtime::pg::agent_turn_admission::{
    AdmissionRequest, ClaimOutcome, MAX_DETAIL_BYTES, MAX_PAYLOAD_BYTES, Settlement, admit_turn,
    begin_effect, claim_next_turn, read_admission, settle_admission_turn,
};
use scarlett_runtime::pg::scarlett_memory::NewMessage;
use serde_json::json;

#[tokio::test]
#[ignore = "requires disposable PostgreSQL lab: SCARLETT_PG_WORKFLOW_DISPOSABLE_DB=yes + SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn admission_validations_reject_malformed_inputs_with_typed_errors()
-> Result<(), Box<dyn Error + Send + Sync>> {
    with_scratch(|pool, _options| async move {
        const THREAD: &str = "validations";
        const RESOURCE: &str = "resource-alpha";
        scarlett_runtime::pg::scarlett_memory::ensure_thread(&pool, THREAD, RESOURCE).await?;

        let empty_owner = claim_next_turn(&pool, RESOURCE, THREAD, "", 600_000).await;
        assert!(
            matches!(empty_owner, Err(QueueAdmissionError::InvalidOwner)),
            "got {empty_owner:?}"
        );
        let low_lease = claim_next_turn(&pool, RESOURCE, THREAD, "owner-1", 999).await;
        assert!(
            matches!(low_lease, Err(QueueAdmissionError::InvalidLease)),
            "got {low_lease:?}"
        );
        let high_lease = claim_next_turn(&pool, RESOURCE, THREAD, "owner-1", 3_600_001).await;
        assert!(
            matches!(high_lease, Err(QueueAdmissionError::InvalidLease)),
            "got {high_lease:?}"
        );

        let nothing = claim_next_turn(&pool, RESOURCE, THREAD, "owner-1", 600_000).await?;
        assert!(matches!(nothing, ClaimOutcome::NothingToClaim));

        let admitted = admit(&pool, THREAD, RESOURCE, json!({"turn": 1})).await?;

        let oversized_owner = format!("worker-{}", "a".repeat(122));
        assert_eq!(oversized_owner.len(), 129);
        let oversized_owner_claim =
            claim_next_turn(&pool, RESOURCE, THREAD, &oversized_owner, 600_000).await;
        assert!(
            matches!(
                oversized_owner_claim,
                Err(QueueAdmissionError::InvalidOwner)
            ),
            "129-byte worker owner must be rejected, got {oversized_owner_claim:?}"
        );
        let still_queued = read_admission(&pool, RESOURCE, THREAD, &admitted.admission_id)
            .await?
            .ok_or_else(|| {
                io::Error::other("admission vanished after rejecting oversized owner")
            })?;
        assert_eq!(still_queued.state, AdmissionState::Queued);
        assert_eq!(still_queued.generation, 0);
        assert!(still_queued.lease_expires_at.is_none());

        let empty_id_effect =
            begin_effect(&pool, RESOURCE, THREAD, "", 0, "owner-1", 600_000).await;
        assert!(
            matches!(
                empty_id_effect,
                Err(QueueAdmissionError::InvalidAdmissionId)
            ),
            "got {:?}",
            empty_id_effect.as_ref().err()
        );
        let empty_id_read = read_admission(&pool, RESOURCE, THREAD, "").await;
        assert!(
            matches!(empty_id_read, Err(QueueAdmissionError::InvalidAdmissionId)),
            "got {empty_id_read:?}"
        );

        let unknown_effect = begin_effect(
            &pool,
            RESOURCE,
            THREAD,
            "no-such-admission",
            0,
            "owner-1",
            600_000,
        )
        .await;
        assert!(
            matches!(unknown_effect, Err(QueueAdmissionError::AdmissionNotFound)),
            "got {:?}",
            unknown_effect.as_ref().err()
        );

        let queued_effect = begin_effect(
            &pool,
            RESOURCE,
            THREAD,
            &admitted.admission_id,
            0,
            "owner-1",
            600_000,
        )
        .await;
        let Err(QueueAdmissionError::NotClaimed { state }) = queued_effect else {
            return Err(io::Error::other(format!(
                "expected NotClaimed, got {:?}",
                queued_effect.as_ref().err()
            ))
            .into());
        };
        assert_eq!(state, AdmissionState::Queued);

        let unknown_read = read_admission(&pool, RESOURCE, THREAD, "no-such-admission").await?;
        assert!(
            unknown_read.is_none(),
            "reading an unknown admission must return None, got {unknown_read:?}"
        );

        let missing_thread = admit_turn(
            &pool,
            &AdmissionRequest {
                thread_id: "no-such-thread",
                resource_id: RESOURCE,
                payload: json!({"turn": 2}),
                retry_key: None,
            },
        )
        .await;
        assert!(
            matches!(missing_thread, Err(QueueAdmissionError::ThreadNotFound)),
            "got {missing_thread:?}"
        );

        let oversized_payload = admit_turn(
            &pool,
            &AdmissionRequest {
                thread_id: THREAD,
                resource_id: RESOURCE,
                payload: json!({"blob": "x".repeat(70_000)}),
                retry_key: None,
            },
        )
        .await;
        assert!(
            matches!(oversized_payload, Err(QueueAdmissionError::PayloadTooLarge)),
            "got {oversized_payload:?}"
        );

        let long_key = "k".repeat(257);
        let long_retry_key = admit_turn(
            &pool,
            &AdmissionRequest {
                thread_id: THREAD,
                resource_id: RESOURCE,
                payload: json!({"turn": 3}),
                retry_key: Some(&long_key),
            },
        )
        .await;
        assert!(
            matches!(long_retry_key, Err(QueueAdmissionError::RetryKeyTooLong)),
            "got {long_retry_key:?}"
        );

        let invalid_state = sqlx::query(
            "UPDATE scarlett_agent_turn_admissions SET state = 'garbage' WHERE admission_id = $1",
        )
        .bind(&admitted.admission_id)
        .execute(&pool)
        .await;
        assert!(matches!(
            &invalid_state,
            Err(sqlx::Error::Database(error)) if error.is_check_violation()
        ));
        let retained = read_admission(&pool, RESOURCE, THREAD, &admitted.admission_id).await?;
        assert_eq!(retained.map(|row| row.state), Some(AdmissionState::Queued));
        Ok(())
    })
    .await
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL lab: SCARLETT_PG_WORKFLOW_DISPOSABLE_DB=yes + SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn db_payload_bound_maps_check_violation_to_typed_payload_too_large()
-> Result<(), Box<dyn Error + Send + Sync>> {
    with_scratch(|pool, _options| async move {
        const THREAD: &str = "db-payload-bound";
        const RESOURCE: &str = "resource-alpha";
        scarlett_runtime::pg::scarlett_memory::ensure_thread(&pool, THREAD, RESOURCE).await?;

        // 65520 hex chars: the serialized JSON stays under the Rust bound
        // (65531 <= 65536) while the stored jsonb exceeds the database CHECK
        // (pg_column_size 65540 > 65536). Only the constraint-name mapping in
        // bound_violation can turn this into the typed error.
        let blob = "9e4f2a7c1b8d5e03".repeat(4095);
        assert_eq!(blob.len(), 65_520);
        let payload = json!({"blob": blob});
        let encoded = serde_json::to_vec(&payload).map_err(|e| io::Error::other(e.to_string()))?;
        assert!(
            encoded.len() <= MAX_PAYLOAD_BYTES,
            "Rust-side bound must pass so only the DB CHECK can reject, got {}",
            encoded.len()
        );

        let admitted = admit_turn(
            &pool,
            &AdmissionRequest {
                thread_id: THREAD,
                resource_id: RESOURCE,
                payload,
                retry_key: None,
            },
        )
        .await;
        assert!(
            matches!(admitted, Err(QueueAdmissionError::PayloadTooLarge)),
            "the payload CHECK must map to PayloadTooLarge, got {admitted:?}"
        );
        Ok(())
    })
    .await
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL lab: SCARLETT_PG_WORKFLOW_DISPOSABLE_DB=yes + SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn db_detail_bound_maps_check_violation_to_typed_detail_too_large()
-> Result<(), Box<dyn Error + Send + Sync>> {
    with_scratch(|pool, _options| async move {
        const THREAD: &str = "db-detail-bound";
        const RESOURCE: &str = "resource-alpha";
        scarlett_runtime::pg::scarlett_memory::ensure_thread(&pool, THREAD, RESOURCE).await?;

        // 16370 chars: outcome_detail JSON stays under the Rust bound
        // (16381 <= 16384) while the stored jsonb exceeds the database CHECK
        // (pg_column_size 16390 > 16384).
        let blob = "a7c4e9f2b1".repeat(1637);
        assert_eq!(blob.len(), 16_370);
        let detail = json!({"blob": blob});
        let encoded = serde_json::to_vec(&detail).map_err(|e| io::Error::other(e.to_string()))?;
        assert!(
            encoded.len() <= MAX_DETAIL_BYTES,
            "Rust-side bound must pass so only the DB CHECK can reject, got {}",
            encoded.len()
        );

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
                detail,
                user: NewMessage {
                    id: "msg-detail-user",
                    thread_id: THREAD,
                    resource_id: RESOURCE,
                    role: "user",
                    content: v2_text_body("prompt"),
                    created_at: Some("2026-12-16T15:00:00.000Z"),
                },
                assistant: NewMessage {
                    id: "msg-detail",
                    thread_id: THREAD,
                    resource_id: RESOURCE,
                    role: "assistant",
                    content: v2_text_body("ok"),
                    created_at: Some("2026-12-16T15:00:01.000Z"),
                },
            },
        )
        .await;
        assert!(
            matches!(settled, Err(QueueAdmissionError::DetailTooLarge)),
            "the detail CHECK must map to DetailTooLarge, got {settled:?}"
        );

        // The failed settle left the admission untouched at effect_started.
        assert_settlement_rolled_back(&pool, THREAD, RESOURCE, &admitted.admission_id, 0).await?;
        Ok(())
    })
    .await
}
