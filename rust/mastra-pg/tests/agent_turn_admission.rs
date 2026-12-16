//! Durable per-thread admission queue integration tests against real
//! independent PostgreSQL databases. Every test owns a scratch database cut
//! from the explicitly enabled disposable database URL, then drives the storage contract with
//! deterministic deadline overrides instead of sleeps. The mastra_threads and mastra_messages shape comes from
//! the in-tree memory_threads_ddl fixture; the admission schema itself is
//! bootstrapped through ensure_admission_schema so the guard trigger and the
//! partial uniqueness indexes are exactly what production creates.

use std::error::Error;
use std::future::Future;
use std::io;
use std::str::FromStr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use mastra_pg::agent_turn_admission::{
    AdmissionReceipt, AdmissionRequest, AdmissionState, ClaimOutcome, MAX_ACTIVE_DEPTH,
    QueueAdmissionError, RedactedAdmission, SettlementOutcome, admit_turn, begin_effect,
    claim_next_turn, ensure_admission_schema, list_thread_admissions, read_admission,
    settle_admission_turn, thread_admission_depth,
};
use mastra_pg::mastra_memory::{self, MemoryError, NewMessage, Order};
use serde_json::{Value, json};
use sqlx::{Connection, PgConnection, PgPool, postgres::PgConnectOptions, postgres::PgPoolOptions};

static NEXT_SCRATCH_SEQ: AtomicU64 = AtomicU64::new(0);

async fn with_scratch<F, Fut>(body: F) -> Result<(), Box<dyn Error + Send + Sync>>
where
    F: FnOnce(PgPool, PgConnectOptions) -> Fut,
    Fut: Future<Output = Result<(), Box<dyn Error + Send + Sync>>> + Send + 'static,
{
    if std::env::var("SCARLETT_PG_WORKFLOW_DISPOSABLE_DB").as_deref() != Ok("yes") {
        return Err(io::Error::other(
            "agent turn admission tests require the disposable PostgreSQL lab: \
             set SCARLETT_PG_WORKFLOW_DISPOSABLE_DB=yes and SCARLETT_PG_WORKFLOW_TEST_URL",
        )
        .into());
    }
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_nanos());
    let name = format!(
        "scratch_agent_turn_admission_{}_{nanos}_{}",
        std::process::id(),
        NEXT_SCRATCH_SEQ.fetch_add(1, Ordering::Relaxed)
    );
    let url = std::env::var("SCARLETT_PG_WORKFLOW_TEST_URL")?;
    let admin_options = PgConnectOptions::from_str(&url)?.database("postgres");
    let mut admin = PgConnection::connect_with(&admin_options).await?;
    sqlx::query(&format!("CREATE DATABASE \"{name}\""))
        .execute(&mut admin)
        .await?;
    let options = admin_options.database(&name);
    // Everything after CREATE is captured so the DROP below always runs,
    // and the body runs on a JoinHandle so an assert panic cannot skip cleanup.
    let outcome: Result<(), Box<dyn Error + Send + Sync>> = async {
        sqlx::query(&format!("ALTER DATABASE \"{name}\" SET timezone TO 'UTC'"))
            .execute(&mut admin)
            .await?;
        let pool_result = PgPoolOptions::new()
            .max_connections(4)
            .connect_with(options.clone())
            .await;
        let result = match pool_result {
            Ok(pool) => {
                let inner = async {
                    sqlx::raw_sql(include_str!("fixtures/memory_threads_ddl.sql"))
                        .execute(&pool)
                        .await?;
                    ensure_admission_schema(&pool).await?;
                    match tokio::spawn(body(pool.clone(), options)).await {
                        Ok(body_outcome) => body_outcome,
                        Err(join_err) => Err(io::Error::other(format!(
                            "test body panicked before scratch cleanup: {join_err:?}"
                        ))
                        .into()),
                    }
                }
                .await;
                pool.close().await;
                inner
            }
            Err(source) => Err(source.into()),
        };
        result
    }
    .await;
    sqlx::query(&format!("DROP DATABASE IF EXISTS \"{name}\" WITH (FORCE)"))
        .execute(&mut admin)
        .await?;
    outcome
}

async fn admit(
    pool: &PgPool,
    thread_id: &str,
    resource_id: &str,
    payload: Value,
) -> Result<RedactedAdmission, Box<dyn Error + Send + Sync>> {
    let receipt = admit_turn(
        pool,
        &AdmissionRequest {
            thread_id,
            resource_id,
            payload,
            retry_key: None,
        },
    )
    .await?;
    let AdmissionReceipt::Admitted(row) = receipt else {
        return Err(io::Error::other(format!(
            "expected a fresh admit on {thread_id}, got {receipt:?}"
        ))
        .into());
    };
    Ok(row)
}

/// Deterministic reserve expiry: shift the stored deadline into the past
/// instead of waiting on the real clock.
async fn expire_reserve_lease(
    pool: &PgPool,
    admission_id: &str,
) -> Result<(), Box<dyn Error + Send + Sync>> {
    let rows = sqlx::query(
        "UPDATE mastra_agent_turn_admissions SET lease_expires_at = lease_expires_at - 600_000 \
         WHERE admission_id = $1 AND lease_expires_at IS NOT NULL",
    )
    .bind(admission_id)
    .execute(pool)
    .await?
    .rows_affected();
    if rows != 1 {
        return Err(io::Error::other(format!(
            "expected exactly one reservable row for {admission_id}, saw {rows}"
        ))
        .into());
    }
    Ok(())
}

/// Deterministic effect-lease expiry, same mechanism as the reserve lease.
async fn expire_effect_lease(
    pool: &PgPool,
    admission_id: &str,
) -> Result<(), Box<dyn Error + Send + Sync>> {
    let rows = sqlx::query(
        "UPDATE mastra_agent_turn_admissions SET effect_lease_expires_at = effect_lease_expires_at - 600_000 \
         WHERE admission_id = $1 AND effect_lease_expires_at IS NOT NULL",
    )
    .bind(admission_id)
    .execute(pool)
    .await?
    .rows_affected();
    if rows != 1 {
        return Err(io::Error::other(format!(
            "expected exactly one effect-started row for {admission_id}, saw {rows}"
        ))
        .into());
    }
    Ok(())
}

fn expect_resource_mismatch<T>(
    result: Result<T, QueueAdmissionError>,
    foreign: &str,
    owned: &str,
) -> Result<(), Box<dyn Error + Send + Sync>> {
    match result {
        Err(QueueAdmissionError::ResourceMismatch) => Ok(()),
        Ok(_) => Err(io::Error::other(format!(
            "expected ResourceMismatch({foreign} vs {owned}), got Ok"
        ))
        .into()),
        Err(other) => Err(io::Error::other(format!(
            "expected ResourceMismatch({foreign} vs {owned}), got {other:?}"
        ))
        .into()),
    }
}

async fn assert_settlement_rolled_back(
    pool: &PgPool,
    thread_id: &str,
    resource_id: &str,
    admission_id: &str,
    expected_message_count: i64,
) -> Result<(), Box<dyn Error + Send + Sync>> {
    let row = read_admission(pool, resource_id, thread_id, admission_id)
        .await?
        .ok_or_else(|| io::Error::other(format!("admission {admission_id} vanished")))?;
    assert_eq!(
        row.state,
        AdmissionState::EffectStarted,
        "a failed settlement append must leave the admission in effect_started"
    );
    assert!(
        row.settled_at.is_none(),
        "a failed settlement append must not write settled_at"
    );
    assert!(
        row.outcome_detail.is_none(),
        "a failed settlement append must not write outcome_detail"
    );
    assert_eq!(
        mastra_memory::count_messages(pool, thread_id, resource_id).await?,
        expected_message_count,
        "a failed settlement append must leave the transcript exactly as it was"
    );
    Ok(())
}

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
async fn held_effect_blocks_successor_before_and_after_expiry_across_fresh_pools()
-> Result<(), Box<dyn Error + Send + Sync>> {
    with_scratch(|pool, options| async move {
        const THREAD: &str = "held-effect";
        const RESOURCE: &str = "resource-alpha";
        mastra_memory::ensure_thread(&pool, THREAD, RESOURCE).await?;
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
            "SELECT effect_token FROM mastra_agent_turn_admissions WHERE admission_id = $1",
        )
        .bind(&first.admission_id)
        .fetch_optional(&pool)
        .await?;
        let real_token = real_token.ok_or_else(|| io::Error::other("effect token missing server-side"))?;
        sqlx::query("UPDATE mastra_agent_turn_admissions SET effect_token = 'forged-token' WHERE admission_id = $1")
            .bind(&first.admission_id)
            .execute(&pool)
            .await?;
        let forged_settle = settle_admission_turn(
            &pool,
            RESOURCE,
            THREAD,
            &permission,
            &SettlementOutcome::Completed { detail: json!({"status": "ok"}) },
            &[],
            None,
        )
        .await;
        assert!(
            matches!(forged_settle, Err(QueueAdmissionError::EffectTokenMismatch)),
            "a forged effect token must fail the settlement fence, got {forged_settle:?}"
        );
        sqlx::query("UPDATE mastra_agent_turn_admissions SET effect_token = $2 WHERE admission_id = $1")
            .bind(&first.admission_id)
            .bind(&real_token)
            .execute(&pool)
            .await?;

        // A completely fresh pool must see the same durable state.
        let fresh_pool = PgPoolOptions::new().max_connections(2).connect_with(options).await?;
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

        let stale_settle = settle_admission_turn(
            &fresh_pool,
            RESOURCE,
            THREAD,
            &permission,
            &SettlementOutcome::Completed { detail: json!({"status": "ok"}) },
            &[],
            None,
        )
        .await;
        let Err(QueueAdmissionError::NotClaimed { state }) = stale_settle else {
            return Err(io::Error::other(format!("expected NotClaimed, got {stale_settle:?}")).into());
        };
        assert_eq!(state, AdmissionState::OutcomeUnknown);
        fresh_pool.close().await;
        Ok(())
    })
    .await
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL lab: SCARLETT_PG_WORKFLOW_DISPOSABLE_DB=yes + SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn wrong_resource_denies_every_admission_surface() -> Result<(), Box<dyn Error + Send + Sync>>
{
    with_scratch(|pool, _options| async move {
        const THREAD: &str = "resource-scope";
        const RESOURCE: &str = "resource-alpha";
        const FOREIGN: &str = "resource-beta";
        mastra_memory::ensure_thread(&pool, THREAD, RESOURCE).await?;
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
            &SettlementOutcome::Completed {
                detail: json!({"status": "ok"}),
            },
            &[],
            None,
        )
        .await;
        assert!(
            matches!(foreign_settle, Err(QueueAdmissionError::AdmissionNotFound)),
            "settlement under a foreign resource must fail closed, got {foreign_settle:?}"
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

#[tokio::test]
#[ignore = "requires disposable PostgreSQL lab: SCARLETT_PG_WORKFLOW_DISPOSABLE_DB=yes + SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn transfer_and_delete_are_guarded_until_admissions_are_terminal()
-> Result<(), Box<dyn Error + Send + Sync>> {
    with_scratch(|pool, _options| async move {
        const THREAD: &str = "transfer-guard";
        const RESOURCE: &str = "resource-alpha";
        const MOVED: &str = "resource-beta";
        mastra_memory::ensure_thread(&pool, THREAD, RESOURCE).await?;
        let first = admit(&pool, THREAD, RESOURCE, json!({"turn": 1})).await?;

        // Transfer blocked while the admission is queued.
        let blocked_transfer =
            sqlx::query(r#"UPDATE mastra_threads SET "resourceId" = $2 WHERE id = $1"#)
                .bind(THREAD)
                .bind(MOVED)
                .execute(&pool)
                .await;
        let Err(sqlx::Error::Database(db)) = blocked_transfer else {
            return Err(
                io::Error::other("thread transfer must be blocked by the admission guard").into(),
            );
        };
        let message = db.message();
        assert!(
            message.contains("nonterminal agent-turn admission"),
            "guard message must name the blocking reason, got: {message}"
        );
        assert!(
            message.contains(&first.admission_id),
            "guard message must name the blocking admission, got: {message}"
        );

        // Delete blocked while the admission is queued.
        let blocked_delete = sqlx::query(r#"DELETE FROM mastra_threads WHERE id = $1"#)
            .bind(THREAD)
            .execute(&pool)
            .await;
        let Err(sqlx::Error::Database(db)) = blocked_delete else {
            return Err(
                io::Error::other("thread delete must be blocked by the admission guard").into(),
            );
        };
        assert!(
            db.message().contains(&first.admission_id),
            "delete guard must name the blocking admission, got: {}",
            db.message()
        );

        // Drive the admission terminal.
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
        let settled = settle_admission_turn(
            &pool,
            RESOURCE,
            THREAD,
            &permission,
            &SettlementOutcome::Completed {
                detail: json!({"status": "ok"}),
            },
            &[],
            None,
        )
        .await?;
        assert_eq!(settled.state, AdmissionState::Completed);
        assert!(!settled.already_settled);

        // The transfer now writes the new resource.
        let moved = sqlx::query(r#"UPDATE mastra_threads SET "resourceId" = $2 WHERE id = $1"#)
            .bind(THREAD)
            .bind(MOVED)
            .execute(&pool)
            .await?
            .rows_affected();
        assert_eq!(moved, 1, "a terminal queue must let the transfer through");
        assert!(mastra_memory::thread_exists(&pool, THREAD, MOVED).await?);
        assert!(!mastra_memory::thread_exists(&pool, THREAD, RESOURCE).await?);

        // The previous owner loses every read surface.
        expect_resource_mismatch(
            read_admission(&pool, RESOURCE, THREAD, &first.admission_id).await,
            RESOURCE,
            MOVED,
        )?;
        expect_resource_mismatch(
            list_thread_admissions(&pool, RESOURCE, THREAD, 0, 256).await,
            RESOURCE,
            MOVED,
        )?;
        expect_resource_mismatch(
            claim_next_turn(&pool, RESOURCE, THREAD, "owner-2", 600_000).await,
            RESOURCE,
            MOVED,
        )?;

        // The new owner inherits an empty queue, not the old queue data.
        assert_eq!(thread_admission_depth(&pool, MOVED, THREAD).await?, 0);
        let empty_claim = claim_next_turn(&pool, MOVED, THREAD, "owner-2", 600_000).await?;
        assert!(
            matches!(empty_claim, ClaimOutcome::NothingToClaim),
            "a moved thread with a terminal queue must have nothing to claim, got {empty_claim:?}"
        );

        // The new owner can run a fresh turn on the moved thread.
        let fresh = admit(&pool, THREAD, MOVED, json!({"turn": 2})).await?;
        assert_eq!(fresh.seq, 1);
        assert_eq!(fresh.resource_id, MOVED);
        assert_ne!(fresh.admission_id, first.admission_id);
        let visible = list_thread_admissions(&pool, MOVED, THREAD, 0, 256).await?;
        assert_eq!(
            visible
                .iter()
                .map(|row| row.admission_id.as_str())
                .collect::<Vec<_>>(),
            [fresh.admission_id.as_str()]
        );
        let claimed = claim_next_turn(&pool, MOVED, THREAD, "owner-2", 600_000).await?;
        let ClaimOutcome::Claimed(row, _) = claimed else {
            return Err(io::Error::other(format!("expected Claimed, got {claimed:?}")).into());
        };
        assert_eq!(row.admission_id, fresh.admission_id);
        let permission = begin_effect(
            &pool,
            MOVED,
            THREAD,
            &fresh.admission_id,
            1,
            "owner-2",
            600_000,
        )
        .await?;
        let settled = settle_admission_turn(
            &pool,
            MOVED,
            THREAD,
            &permission,
            &SettlementOutcome::KnownFailed {
                detail: json!({"status": "failed"}),
            },
            &[],
            None,
        )
        .await?;
        assert_eq!(settled.state, AdmissionState::KnownFailed);

        // Delete allowed once everything is terminal.
        let deleted = sqlx::query(r#"DELETE FROM mastra_threads WHERE id = $1"#)
            .bind(THREAD)
            .execute(&pool)
            .await?
            .rows_affected();
        assert_eq!(deleted, 1);
        assert!(!mastra_memory::thread_exists(&pool, THREAD, MOVED).await?);
        Ok(())
    })
    .await
}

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

#[tokio::test]
#[ignore = "requires disposable PostgreSQL lab: SCARLETT_PG_WORKFLOW_DISPOSABLE_DB=yes + SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn redacted_projection_never_carries_effect_token_or_payload()
-> Result<(), Box<dyn Error + Send + Sync>> {
    with_scratch(|pool, _options| async move {
        const THREAD: &str = "projection";
        const RESOURCE: &str = "resource-alpha";
        const MARKER: &str = "payload-secret-77";
        mastra_memory::ensure_thread(&pool, THREAD, RESOURCE).await?;
        let payload = json!({"marker": MARKER, "turn": 1});
        let receipt = admit_turn(&pool, &AdmissionRequest {
            thread_id: THREAD,
            resource_id: RESOURCE,
            payload: payload.clone(),
            retry_key: Some("rk-proj"),
        })
        .await?;
        let AdmissionReceipt::Admitted(redacted) = receipt else {
            return Err(io::Error::other(format!("expected Admitted, got {receipt:?}")).into());
        };
        let claimed = claim_next_turn(&pool, RESOURCE, THREAD, "owner-1", 600_000).await?;
        let ClaimOutcome::Claimed(_, _) = claimed else {
            return Err(io::Error::other(format!("expected Claimed, got {claimed:?}")).into());
        };
        let permission = begin_effect(&pool, RESOURCE, THREAD, &redacted.admission_id, 1, "owner-1", 600_000).await?;

        // The server-side row really carries the token and payload, so the
        // projection assertions below strip them rather than trivially pass.
        let stored: Option<(Option<String>, Value)> = sqlx::query_as(
            "SELECT effect_token, payload FROM mastra_agent_turn_admissions WHERE admission_id = $1",
        )
        .bind(&redacted.admission_id)
        .fetch_optional(&pool)
        .await?;
        let stored = stored.ok_or_else(|| io::Error::other("admission row vanished"))?;
        let token = stored.0.ok_or_else(|| io::Error::other("effect token missing server-side"))?;
        assert!(!token.is_empty());
        assert_eq!(stored.1["marker"], json!(MARKER));

        let listed = read_admission(&pool, RESOURCE, THREAD, &redacted.admission_id)
            .await?
            .ok_or_else(|| io::Error::other("redacted admission vanished"))?;
        for candidate in [serde_json::to_value(&redacted)?, serde_json::to_value(&listed)?] {
            let object = candidate
                .as_object()
                .ok_or_else(|| io::Error::other("redacted admission is not an object"))?;
            assert!(object.get("payload").is_none(), "projection must not carry payload");
            for key in object.keys() {
                assert!(
                    !key.to_lowercase().contains("token"),
                    "projection must not carry token field {key}"
                );
            }
            let serialized = serde_json::to_string(&candidate)?;
            assert!(
                !serialized.contains(MARKER),
                "projection must not leak the payload marker"
            );
        }

        // The permission surface exposes the payload through its accessor and
        // the fencing values, never the token.
        assert_eq!(permission.payload()["marker"], json!(MARKER));
        assert_eq!(permission.admission_id(), redacted.admission_id);
        assert_eq!(permission.generation(), 1);
        assert!(permission.effect_deadline_ms() > permission.effect_started_at_ms());
        Ok(())
    })
    .await
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL lab: SCARLETT_PG_WORKFLOW_DISPOSABLE_DB=yes + SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn retry_key_replays_identical_payload_and_conflicts_on_divergence()
-> Result<(), Box<dyn Error + Send + Sync>> {
    with_scratch(|pool, _options| async move {
        const THREAD: &str = "retry-key";
        const RESOURCE: &str = "resource-alpha";
        mastra_memory::ensure_thread(&pool, THREAD, RESOURCE).await?;
        let payload = json!({"turn": 1, "body": "same"});
        let first = admit_turn(
            &pool,
            &AdmissionRequest {
                thread_id: THREAD,
                resource_id: RESOURCE,
                payload: payload.clone(),
                retry_key: Some("rk-1"),
            },
        )
        .await?;
        let AdmissionReceipt::Admitted(first) = first else {
            return Err(io::Error::other(format!("expected Admitted, got {first:?}")).into());
        };
        assert_eq!(first.seq, 1);

        let replay = admit_turn(
            &pool,
            &AdmissionRequest {
                thread_id: THREAD,
                resource_id: RESOURCE,
                payload: payload.clone(),
                retry_key: Some("rk-1"),
            },
        )
        .await?;
        let AdmissionReceipt::Replayed(row) = replay else {
            return Err(io::Error::other(format!("expected Replayed, got {replay:?}")).into());
        };
        assert_eq!(row.admission_id, first.admission_id);
        assert_eq!(row.seq, first.seq);

        let conflict = admit_turn(
            &pool,
            &AdmissionRequest {
                thread_id: THREAD,
                resource_id: RESOURCE,
                payload: json!({"turn": 1, "body": "different"}),
                retry_key: Some("rk-1"),
            },
        )
        .await;
        let Err(QueueAdmissionError::RetryKeyConflict { admission_id }) = conflict else {
            return Err(
                io::Error::other(format!("expected RetryKeyConflict, got {conflict:?}")).into(),
            );
        };
        assert_eq!(admission_id, first.admission_id);

        // Unkeyed requests are always distinct rows.
        let second = admit(&pool, THREAD, RESOURCE, json!({"turn": 2})).await?;
        let third = admit(&pool, THREAD, RESOURCE, json!({"turn": 3})).await?;
        assert_eq!(second.seq, 2);
        assert_eq!(third.seq, 3);
        assert_ne!(second.admission_id, third.admission_id);
        assert_eq!(thread_admission_depth(&pool, RESOURCE, THREAD).await?, 3);
        Ok(())
    })
    .await
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL lab: SCARLETT_PG_WORKFLOW_DISPOSABLE_DB=yes + SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn capacity_boundary_admits_through_max_depth_then_blocks_overflow()
-> Result<(), Box<dyn Error + Send + Sync>> {
    with_scratch(|pool, _options| async move {
        const THREAD: &str = "capacity";
        const RESOURCE: &str = "resource-alpha";
        mastra_memory::ensure_thread(&pool, THREAD, RESOURCE).await?;
        for turn in 1..=MAX_ACTIVE_DEPTH {
            let row = admit(&pool, THREAD, RESOURCE, json!({"turn": turn})).await?;
            assert_eq!(row.seq, turn);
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
            &SettlementOutcome::Completed {
                detail: json!({"status": "ok"}),
            },
            &[],
            None,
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

#[tokio::test]
#[ignore = "requires disposable PostgreSQL lab: SCARLETT_PG_WORKFLOW_DISPOSABLE_DB=yes + SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn list_admissions_paginate_by_seq_with_validation_bounds()
-> Result<(), Box<dyn Error + Send + Sync>> {
    with_scratch(|pool, _options| async move {
        const THREAD: &str = "pagination";
        const RESOURCE: &str = "resource-alpha";
        mastra_memory::ensure_thread(&pool, THREAD, RESOURCE).await?;
        for turn in 1..=3i64 {
            admit(&pool, THREAD, RESOURCE, json!({"turn": turn})).await?;
        }

        let all = list_thread_admissions(&pool, RESOURCE, THREAD, 0, 256).await?;
        let seqs: Vec<i64> = all.iter().map(|row| row.seq).collect();
        assert_eq!(seqs, vec![1, 2, 3]);

        let page = list_thread_admissions(&pool, RESOURCE, THREAD, 1, 1).await?;
        assert_eq!(page.len(), 1);
        assert_eq!(page[0].seq, 2);

        let tail = list_thread_admissions(&pool, RESOURCE, THREAD, 3, 256).await?;
        assert!(
            tail.is_empty(),
            "after_seq past the newest row must return nothing"
        );

        let negative = list_thread_admissions(&pool, RESOURCE, THREAD, -1, 256).await;
        assert!(
            matches!(negative, Err(QueueAdmissionError::NegativeSeq)),
            "got {negative:?}"
        );
        let zero_limit = list_thread_admissions(&pool, RESOURCE, THREAD, 0, 0).await;
        assert!(
            matches!(zero_limit, Err(QueueAdmissionError::LimitTooLarge)),
            "got {zero_limit:?}"
        );
        let big_limit = list_thread_admissions(&pool, RESOURCE, THREAD, 0, 257).await;
        assert!(
            matches!(big_limit, Err(QueueAdmissionError::LimitTooLarge)),
            "got {big_limit:?}"
        );
        Ok(())
    })
    .await
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL lab: SCARLETT_PG_WORKFLOW_DISPOSABLE_DB=yes + SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn admission_validations_reject_malformed_inputs_with_typed_errors()
-> Result<(), Box<dyn Error + Send + Sync>> {
    with_scratch(|pool, _options| async move {
        const THREAD: &str = "validations";
        const RESOURCE: &str = "resource-alpha";
        mastra_memory::ensure_thread(&pool, THREAD, RESOURCE).await?;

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
            "UPDATE mastra_agent_turn_admissions SET state = 'garbage' WHERE admission_id = $1",
        )
        .bind(&admitted.admission_id)
        .execute(&pool)
        .await;
        assert!(matches!(&invalid_state, Err(sqlx::Error::Database(error)) if error.is_check_violation()));
        let retained = read_admission(&pool, RESOURCE, THREAD, &admitted.admission_id).await?;
        assert_eq!(retained.map(|row| row.state), Some(AdmissionState::Queued));
        Ok(())
    })
    .await
}
