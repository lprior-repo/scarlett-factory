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

#[tokio::test]
#[ignore = "requires disposable PostgreSQL lab: SCARLETT_PG_WORKFLOW_DISPOSABLE_DB=yes + SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn nothing_to_claim_reuses_a_healthy_connection_without_open_transaction()
-> Result<(), Box<dyn Error + Send + Sync>> {
    with_scratch(|pool, options| async move {
        const THREAD: &str = "nothing-to-claim";
        const RESOURCE: &str = "resource-alpha";
        const APP_NAME: &str = "nothing-to-claim-pool";
        mastra_memory::ensure_thread(&pool, THREAD, RESOURCE).await?;

        // Plain production-shaped pool on a single connection: no after_release
        // rollback crutch. Every claim round must leave the one backend clean.
        let plain = PgPoolOptions::new()
            .max_connections(1)
            .connect_with(options.clone().application_name(APP_NAME))
            .await?;
        let mut pids: Vec<i64> = Vec::new();
        for round in 0..3 {
            let outcome = tokio::time::timeout(
                std::time::Duration::from_secs(10),
                claim_next_turn(&plain, RESOURCE, THREAD, "owner-1", 600_000),
            )
            .await
            .map_err(|_| io::Error::other(format!("claim round {round} timed out")))??;
            assert!(
                matches!(outcome, ClaimOutcome::NothingToClaim),
                "an empty queue must report NothingToClaim, got {outcome:?}"
            );

            // Between rounds no backend of this pool may sit idle in
            // transaction: every claim path commits before returning.
            let idle: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM pg_stat_activity \
                 WHERE datname = current_database() \
                   AND application_name = $1 \
                   AND state = 'idle in transaction'",
            )
            .bind(APP_NAME)
            .fetch_one(&plain)
            .await?;
            assert_eq!(
                idle, 0,
                "claim round {round} left a transaction open on a pooled backend"
            );

            // The thread row must be lock-free after every round: a leftover
            // open transaction would hold its FOR UPDATE lock.
            let mut probe = PgConnection::connect_with(&options.clone()).await?;
            sqlx::query("BEGIN").execute(&mut probe).await?;
            sqlx::query(
                r#"SELECT "resourceId" FROM mastra_threads WHERE id = $1 FOR UPDATE NOWAIT"#,
            )
            .bind(THREAD)
            .execute(&mut probe)
            .await
            .map_err(|source| {
                io::Error::other(format!(
                    "round {round} NOWAIT probe hit a held lock: {source}"
                ))
            })?;
            sqlx::query("COMMIT").execute(&mut probe).await?;

            // One healthy backend serves every round: nothing-to-claim must
            // not churn connections.
            let pid: i64 = sqlx::query_scalar("SELECT pg_backend_pid()::bigint")
                .fetch_one(&plain)
                .await?;
            pids.push(pid);
        }
        assert!(
            pids.windows(2).all(|pair| pair[0] == pair[1]),
            "nothing-to-claim churned connections: {pids:?}"
        );
        plain.close().await;
        Ok(())
    })
    .await
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL lab: SCARLETT_PG_WORKFLOW_DISPOSABLE_DB=yes + SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn nothing_to_claim_reuses_a_healthy_connection_without_open_transaction()
-> Result<(), Box<dyn Error + Send + Sync>> {
    with_scratch(|pool, options| async move {
        const THREAD: &str = "nothing-to-claim";
        const RESOURCE: &str = "resource-alpha";
        const APP_NAME: &str = "nothing-to-claim-pool";
        mastra_memory::ensure_thread(&pool, THREAD, RESOURCE).await?;

        // Plain production-shaped pool on a single connection: no after_release
        // rollback crutch. Every claim round must leave the one backend clean.
        let plain = PgPoolOptions::new()
            .max_connections(1)
            .connect_with(options.clone().application_name(APP_NAME))
            .await?;
        let mut pids: Vec<i64> = Vec::new();
        for round in 0..3 {
            let outcome = tokio::time::timeout(
                std::time::Duration::from_secs(10),
                claim_next_turn(&plain, RESOURCE, THREAD, "owner-1", 600_000),
            )
            .await
            .map_err(|_| io::Error::other(format!("claim round {round} timed out")))??;
            assert!(
                matches!(outcome, ClaimOutcome::NothingToClaim),
                "an empty queue must report NothingToClaim, got {outcome:?}"
            );

            // Between rounds no backend of this pool may sit idle in
            // transaction: every claim path commits before returning.
            let idle: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM pg_stat_activity \
                 WHERE datname = current_database() \
                   AND application_name = $1 \
                   AND state = 'idle in transaction'",
            )
            .bind(APP_NAME)
            .fetch_one(&plain)
            .await?;
            assert_eq!(
                idle, 0,
                "claim round {round} left a transaction open on a pooled backend"
            );

            // The thread row must be lock-free after every round: a leftover
            // open transaction would hold its FOR UPDATE lock.
            let mut probe = PgConnection::connect_with(&options.clone()).await?;
            sqlx::query("BEGIN").execute(&mut probe).await?;
            sqlx::query(
                r#"SELECT "resourceId" FROM mastra_threads WHERE id = $1 FOR UPDATE NOWAIT"#,
            )
            .bind(THREAD)
            .execute(&mut probe)
            .await
            .map_err(|source| {
                io::Error::other(format!(
                    "round {round} NOWAIT probe hit a held lock: {source}"
                ))
            })?;
            sqlx::query("COMMIT").execute(&mut probe).await?;

            // One healthy backend serves every round: nothing-to-claim must
            // not churn connections.
            let pid: i64 = sqlx::query_scalar("SELECT pg_backend_pid()::bigint")
                .fetch_one(&plain)
                .await?;
            pids.push(pid);
        }
        assert!(
            pids.windows(2).all(|pair| pair[0] == pair[1]),
            "nothing-to-claim churned connections: {pids:?}"
        );
        plain.close().await;
        Ok(())
    })
    .await
}
