use super::*;
use scarlett_runtime::pg::agent_turn_admission::{
    ClaimOutcome, MAX_LIST_LIMIT, Settlement, begin_effect, claim_next_turn,
    list_thread_admissions, settle_admission_turn, thread_admission_depth,
};
use serde_json::json;

#[tokio::test]
#[ignore = "requires disposable PostgreSQL lab: SCARLETT_PG_WORKFLOW_DISPOSABLE_DB=yes + SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn list_admissions_paginate_by_seq_with_validation_bounds()
-> Result<(), Box<dyn Error + Send + Sync>> {
    with_scratch(|pool, _options| async move {
        const THREAD: &str = "pagination";
        const RESOURCE: &str = "resource-alpha";
        scarlett_runtime::pg::scarlett_memory::ensure_thread(&pool, THREAD, RESOURCE).await?;

        let mut expected_ids = Vec::new();
        for i in 0..5 {
            let admitted = admit(&pool, THREAD, RESOURCE, json!({"turn": i})).await?;
            expected_ids.push(admitted.admission_id);
        }

        // Terminal receipts remain part of sequence-based history even though
        // they no longer contribute to the active queue depth.
        let claimed = claim_next_turn(&pool, RESOURCE, THREAD, "owner-pagination", 600_000).await?;
        let ClaimOutcome::Claimed(head, _) = claimed else {
            return Err(io::Error::other(format!("expected Claimed, got {claimed:?}")).into());
        };
        assert_eq!(head.admission_id, expected_ids[0]);
        assert_eq!(head.seq, 1);
        let permission = begin_effect(
            &pool,
            RESOURCE,
            THREAD,
            &head.admission_id,
            1,
            "owner-pagination",
            600_000,
        )
        .await?;
        let settlement = settle_admission_turn(
            &pool,
            RESOURCE,
            THREAD,
            &permission,
            &Settlement::KnownFailed {
                detail: json!({"reason": "provider_rejected"}),
            },
        )
        .await?;
        assert_eq!(settlement.admission_id, expected_ids[0]);
        assert_eq!(settlement.state, AdmissionState::KnownFailed);
        assert!(!settlement.already_settled);

        let page = list_thread_admissions(&pool, RESOURCE, THREAD, 0, 2).await?;
        assert_eq!(page.len(), 2);
        assert_eq!(page[0].seq, 1);
        assert_eq!(page[1].seq, 2);
        assert_eq!(page[0].admission_id, expected_ids[0]);
        assert_eq!(page[0].state, AdmissionState::KnownFailed);
        assert_eq!(page[1].admission_id, expected_ids[1]);

        let tail = list_thread_admissions(&pool, RESOURCE, THREAD, 3, 10).await?;
        assert_eq!(tail.len(), 2);
        assert_eq!(tail[0].seq, 4);
        assert_eq!(tail[1].seq, 5);
        assert_eq!(tail[0].admission_id, expected_ids[3]);
        assert_eq!(tail[1].admission_id, expected_ids[4]);

        let offset_page = list_thread_admissions(&pool, RESOURCE, THREAD, 2, 2).await?;
        assert_eq!(offset_page.len(), 2);
        assert_eq!(offset_page[0].admission_id, expected_ids[2]);
        assert_eq!(offset_page[1].admission_id, expected_ids[3]);

        // Input validation.
        let bad_limit = list_thread_admissions(&pool, RESOURCE, THREAD, 0, 0).await;
        assert!(
            matches!(bad_limit, Err(QueueAdmissionError::LimitTooSmall)),
            "a zero limit must be refused, got {bad_limit:?}"
        );
        let huge_limit =
            list_thread_admissions(&pool, RESOURCE, THREAD, 0, MAX_LIST_LIMIT + 1).await;
        assert!(
            matches!(huge_limit, Err(QueueAdmissionError::LimitTooLarge)),
            "an oversized limit must be refused, got {huge_limit:?}"
        );
        let negative_offset = list_thread_admissions(&pool, RESOURCE, THREAD, -1, 10).await;
        assert!(
            matches!(negative_offset, Err(QueueAdmissionError::NegativeSeq)),
            "a negative after_seq must be refused, got {negative_offset:?}"
        );

        // Depth agrees with the queue length the listing reports.
        assert_eq!(
            thread_admission_depth(&pool, RESOURCE, THREAD).await?,
            expected_ids.len() as i64 - 1
        );
        Ok(())
    })
    .await
}
