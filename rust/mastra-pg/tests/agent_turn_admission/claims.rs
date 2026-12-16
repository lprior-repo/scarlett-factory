use super::*;
use mastra_pg::agent_turn_admission::{
    ClaimOutcome, begin_effect, claim_next_turn, thread_admission_depth,
};
use serde_json::json;

#[tokio::test]
#[ignore = "requires disposable PostgreSQL lab: SCARLETT_PG_WORKFLOW_DISPOSABLE_DB=yes + SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn simultaneous_claims_yield_one_reservation_and_one_already_reserved()
-> Result<(), Box<dyn Error + Send + Sync>> {
    with_scratch(|pool, _options| async move {
        const THREAD: &str = "simultaneous-claims";
        const RESOURCE: &str = "resource-alpha";
        mastra_memory::ensure_thread(&pool, THREAD, RESOURCE).await?;
        let first_admission = admit(&pool, THREAD, RESOURCE, json!({"turn": 1})).await?;

        let (first, second) = tokio::join!(
            claim_next_turn(&pool, RESOURCE, THREAD, "owner-a", 600_000),
            claim_next_turn(&pool, RESOURCE, THREAD, "owner-b", 600_000),
        );
        let first = first?;
        let second = second?;

        let (claimed, reserved) = match (first, second) {
            (ClaimOutcome::Claimed(row, reclaimed), ClaimOutcome::AlreadyReserved(other)) => {
                assert!(!reclaimed, "a fresh claim must not report reclaim");
                (row, other)
            }
            (ClaimOutcome::AlreadyReserved(other), ClaimOutcome::Claimed(row, reclaimed)) => {
                assert!(!reclaimed, "a fresh claim must not report reclaim");
                (row, other)
            }
            (left, right) => {
                return Err(io::Error::other(format!(
                    "exactly one simultaneous claim must reserve; got {left:?} and {right:?}"
                ))
                .into());
            }
        };

        assert_eq!(claimed.admission_id, first_admission.admission_id);
        assert_eq!(
            claimed.generation, 1,
            "a fresh reserve must advance generation to 1"
        );
        assert_eq!(claimed.state, AdmissionState::Reserved);
        assert_eq!(reserved.admission_id, first_admission.admission_id);
        assert_eq!(reserved.generation, 1);
        assert_eq!(reserved.state, AdmissionState::Reserved);
        assert_eq!(thread_admission_depth(&pool, RESOURCE, THREAD).await?, 1);
        Ok(())
    })
    .await
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL lab: SCARLETT_PG_WORKFLOW_DISPOSABLE_DB=yes + SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn expired_reservation_cannot_begin_effect_and_reclaims_same_id_next_generation()
-> Result<(), Box<dyn Error + Send + Sync>> {
    with_scratch(|pool, _options| async move {
        const THREAD: &str = "expired-reclaim";
        const RESOURCE: &str = "resource-alpha";
        mastra_memory::ensure_thread(&pool, THREAD, RESOURCE).await?;
        let admitted = admit(&pool, THREAD, RESOURCE, json!({"turn": 1})).await?;
        assert_eq!(admitted.generation, 0);

        let claimed = claim_next_turn(&pool, RESOURCE, THREAD, "owner-1", 1_000).await?;
        let ClaimOutcome::Claimed(reserved, reclaimed) = claimed else {
            return Err(io::Error::other(format!("expected Claimed, got {claimed:?}")).into());
        };
        assert!(!reclaimed);
        assert_eq!(reserved.generation, 1);

        expire_reserve_lease(&pool, &admitted.admission_id).await?;

        let expired_start = begin_effect(
            &pool,
            RESOURCE,
            THREAD,
            &admitted.admission_id,
            1,
            "owner-1",
            600_000,
        )
        .await;
        assert!(
            matches!(expired_start, Err(QueueAdmissionError::ReservationExpired)),
            "an expired reservation must refuse effect start, got {:?}",
            expired_start.as_ref().err()
        );

        let reclaimed = claim_next_turn(&pool, RESOURCE, THREAD, "owner-2", 2_000).await?;
        let ClaimOutcome::Claimed(row, reclaimed_flag) = reclaimed else {
            return Err(
                io::Error::other(format!("expected reclaim Claimed, got {reclaimed:?}")).into(),
            );
        };
        assert!(
            reclaimed_flag,
            "reclaiming an expired reservation must report reclaimed"
        );
        assert_eq!(
            row.admission_id, admitted.admission_id,
            "reclaim must keep the same admission id"
        );
        assert_eq!(
            row.generation, 2,
            "reclaim must advance generation past the reserved generation"
        );
        assert_eq!(row.state, AdmissionState::Reserved);

        let stale_generation = begin_effect(
            &pool,
            RESOURCE,
            THREAD,
            &admitted.admission_id,
            1,
            "owner-2",
            600_000,
        )
        .await;
        let Err(QueueAdmissionError::StaleGeneration { expected, found }) = stale_generation else {
            return Err(io::Error::other(format!(
                "expected StaleGeneration, got {:?}",
                stale_generation.as_ref().err()
            ))
            .into());
        };
        assert_eq!(expected, 1);
        assert_eq!(found, 2);

        let wrong_owner = begin_effect(
            &pool,
            RESOURCE,
            THREAD,
            &admitted.admission_id,
            2,
            "owner-3",
            600_000,
        )
        .await;
        assert!(
            matches!(wrong_owner, Err(QueueAdmissionError::OwnerMismatch)),
            "a non-reserving owner must be refused, got {:?}",
            wrong_owner.as_ref().err()
        );

        let permission = begin_effect(
            &pool,
            RESOURCE,
            THREAD,
            &admitted.admission_id,
            2,
            "owner-2",
            600_000,
        )
        .await?;
        assert_eq!(permission.generation(), 2);
        assert_eq!(permission.admission_id(), admitted.admission_id);
        assert!(permission.effect_deadline_ms() > permission.effect_started_at_ms());

        let second_start = begin_effect(
            &pool,
            RESOURCE,
            THREAD,
            &admitted.admission_id,
            2,
            "owner-2",
            600_000,
        )
        .await;
        assert!(
            matches!(second_start, Err(QueueAdmissionError::EffectAlreadyStarted)),
            "a second effect start must be refused, got {:?}",
            second_start.as_ref().err()
        );
        Ok(())
    })
    .await
}
