use super::*;
use scarlett_runtime::pg::agent_turn_admission::{
    ClaimOutcome, Settlement, begin_effect, claim_next_turn, settle_admission_turn,
};
use scarlett_runtime::pg::scarlett_memory::{NewMessage, Order};
use serde_json::json;
use sqlx::{Connection, Executor, PgConnection};

#[tokio::test]
#[ignore = "requires disposable PostgreSQL lab: SCARLETT_PG_WORKFLOW_DISPOSABLE_DB=yes + SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn effect_expiry_blocks_claim_and_settlement_then_keeps_successor_queued()
-> Result<(), Box<dyn Error + Send + Sync>> {
    with_scratch(|pool, _options| async move {
        const THREAD: &str = "deadline-races";
        const RESOURCE: &str = "resource-alpha";
        scarlett_runtime::pg::scarlett_memory::ensure_thread(&pool, THREAD, RESOURCE).await?;
        let first = admit(&pool, THREAD, RESOURCE, json!({"turn": 1})).await?;
        let second = admit(&pool, THREAD, RESOURCE, json!({"turn": 2})).await?;
        assert_eq!(second.seq, first.seq + 1);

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
            1_000,
        )
        .await?;

        // The effect deadline passes before any claimant runs.
        expire_effect_lease(&pool, &first.admission_id).await?;
        let expired = settle_admission_turn(
            &pool,
            RESOURCE,
            THREAD,
            &permission,
            &Settlement::Completed {
                detail: json!({"status": "ok"}),
                user: NewMessage {
                    id: "msg-dr-u",
                    thread_id: THREAD,
                    resource_id: RESOURCE,
                    role: "user",
                    content: v2_text_body("dr prompt"),
                    created_at: Some("2026-12-16T10:00:00.000Z"),
                },
                assistant: NewMessage {
                    id: "msg-dr-a",
                    thread_id: THREAD,
                    resource_id: RESOURCE,
                    role: "assistant",
                    content: v2_text_body("dr answer"),
                    created_at: Some("2026-12-16T10:00:01.000Z"),
                },
            },
        )
        .await;
        assert!(
            matches!(expired, Err(QueueAdmissionError::EffectExpired)),
            "an expired effect deadline must fail the settlement, got {expired:?}"
        );
        assert_eq!(
            scarlett_runtime::pg::scarlett_memory::count_messages(&pool, THREAD, RESOURCE).await?,
            0,
            "the expired settlement must write no transcript rows"
        );

        // The next claim converts the head to outcome_unknown and blocks.
        let converted = claim_next_turn(&pool, RESOURCE, THREAD, "owner-2", 600_000).await?;
        assert!(
            matches!(converted, ClaimOutcome::Blocked(_)),
            "an expired effect head must block the queue, got {converted:?}"
        );
        let head = read_admission(&pool, RESOURCE, THREAD, &first.admission_id)
            .await?
            .ok_or_else(|| io::Error::other("head admission vanished"))?;
        assert_eq!(head.state, AdmissionState::OutcomeUnknown);

        // The successor stays durable and queued behind the unknown head.
        let successor = read_admission(&pool, RESOURCE, THREAD, &second.admission_id)
            .await?
            .ok_or_else(|| io::Error::other("successor admission vanished"))?;
        assert_eq!(successor.state, AdmissionState::Queued);
        let blocked_again = claim_next_turn(&pool, RESOURCE, THREAD, "owner-3", 600_000).await?;
        assert!(
            matches!(blocked_again, ClaimOutcome::Blocked(_)),
            "the unknown head must keep blocking, got {blocked_again:?}"
        );
        Ok(())
    })
    .await
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL lab: SCARLETT_PG_WORKFLOW_DISPOSABLE_DB=yes + SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn settlement_first_blocks_claim_and_terminal_replay_ignores_deadline()
-> Result<(), Box<dyn Error + Send + Sync>> {
    with_scratch(|pool, _options| async move {
        const THREAD: &str = "deadline-settled";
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
        let completion = Settlement::Completed {
            detail: json!({"status": "ok"}),
            user: NewMessage {
                id: "msg-ds-u",
                thread_id: THREAD,
                resource_id: RESOURCE,
                role: "user",
                content: v2_text_body("ds prompt"),
                created_at: Some("2026-12-16T10:00:00.000Z"),
            },
            assistant: NewMessage {
                id: "msg-ds-a",
                thread_id: THREAD,
                resource_id: RESOURCE,
                role: "assistant",
                content: v2_text_body("ds answer"),
                created_at: Some("2026-12-16T10:00:01.000Z"),
            },
        };
        let settled =
            settle_admission_turn(&pool, RESOURCE, THREAD, &permission, &completion).await?;
        assert!(!settled.already_settled);

        // A settled turn is no longer claimable.
        let claim = claim_next_turn(&pool, RESOURCE, THREAD, "owner-2", 600_000).await?;
        assert!(
            matches!(claim, ClaimOutcome::NothingToClaim),
            "a settled turn must not be claimable, got {claim:?}"
        );

        // The effect deadline passes after settlement; the identical receipt
        // still replays because terminal replay never re-checks the deadline.
        expire_effect_lease(&pool, &admitted.admission_id).await?;
        let replayed =
            settle_admission_turn(&pool, RESOURCE, THREAD, &permission, &completion).await?;
        assert!(
            replayed.already_settled,
            "terminal replay must ignore the deadline"
        );
        assert_eq!(replayed.state, AdmissionState::Completed);
        assert_eq!(
            scarlett_runtime::pg::scarlett_memory::count_messages(&pool, THREAD, RESOURCE).await?,
            2
        );
        Ok(())
    })
    .await
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL lab: SCARLETT_PG_WORKFLOW_DISPOSABLE_DB=yes + SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn settlement_waiting_on_row_lock_fails_when_its_deadline_passes()
-> Result<(), Box<dyn Error + Send + Sync>> {
    with_scratch(|pool, options| async move {
        const THREAD: &str = "deadline-lock-wait";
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

        // Hold the admission row lock from a raw session so the settlement
        // blocks on it, then expire the effect deadline while it waits.
        let mut blocker = PgConnection::connect_with(&options.clone()).await?;
        sqlx::query("BEGIN").execute(&mut blocker).await?;
        sqlx::query(
            "SELECT admission_id FROM scarlett_agent_turn_admissions WHERE admission_id=$1 FOR UPDATE",
        )
        .bind(&admitted.admission_id)
        .execute(&mut blocker)
        .await?;
        let blocker_pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
            .fetch_one(&mut blocker)
            .await?;
        let mut observer = PgConnection::connect_with(&options.clone()).await?;

        let settle_pool = pool.clone();
        let completion = Settlement::Completed {
            detail: json!({"status": "ok"}),
            user: NewMessage {
                id: "msg-dl-u",
                thread_id: THREAD,
                resource_id: RESOURCE,
                role: "user",
                content: v2_text_body("dl prompt"),
                created_at: Some("2026-12-16T10:00:00.000Z"),
            },
            assistant: NewMessage {
                id: "msg-dl-a",
                thread_id: THREAD,
                resource_id: RESOURCE,
                role: "assistant",
                content: v2_text_body("dl answer"),
                created_at: Some("2026-12-16T10:00:01.000Z"),
            },
        };
        let settle_task = tokio::spawn(async move {
            settle_admission_turn(&settle_pool, RESOURCE, THREAD, &permission, &completion).await
        });

        // Do not expire the lease until PostgreSQL confirms this settlement
        // backend is waiting on the admission row lock held by `blocker`.
        let wait_for_lock = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            async {
                loop {
                    let waiting_pid = sqlx::query_scalar::<_, i32>(
                        "SELECT activity.pid FROM pg_stat_activity AS activity \
                         WHERE activity.datname = current_database() \
                           AND activity.pid <> pg_backend_pid() AND activity.pid <> $1 \
                           AND activity.state = 'active' AND activity.wait_event_type = 'Lock' \
                           AND $1 = ANY(pg_blocking_pids(activity.pid)) \
                           AND activity.query LIKE '%FROM scarlett_agent_turn_admissions WHERE thread_id =%' \
                         LIMIT 1",
                    )
                    .bind(blocker_pid)
                    .fetch_optional(&mut observer)
                    .await?;
                    if let Some(pid) = waiting_pid {
                        break Ok::<_, sqlx::Error>(pid);
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(10)).await;
                }
            },
        )
        .await;
        let settlement_pid = match wait_for_lock {
            Ok(Ok(pid)) => pid,
            Ok(Err(error)) => {
                settle_task.abort();
                let _ = settle_task.await;
                sqlx::query("ROLLBACK").execute(&mut blocker).await?;
                return Err(error.into());
            }
            Err(_) => {
                settle_task.abort();
                let _ = settle_task.await;
                sqlx::query("ROLLBACK").execute(&mut blocker).await?;
                return Err(io::Error::other(
                    "settlement did not block on the held admission row lock",
                )
                .into());
            }
        };

        // Expire through the lock holder itself: the pool's UPDATE would
        // block on the same row lock the settlement waits on.
        sqlx::query(
            "UPDATE scarlett_agent_turn_admissions SET effect_lease_expires_at = 1 WHERE admission_id = $1",
        )
        .bind(&admitted.admission_id)
        .execute(&mut blocker)
        .await?;
        sqlx::query("COMMIT").execute(&mut blocker).await?;
        let outcome = settle_task.await.map_err(|source| {
            io::Error::other(format!("settlement task panicked: {source:?}"))
        })?;
        assert!(
            matches!(outcome, Err(QueueAdmissionError::EffectExpired)),
            "settlement backend {settlement_pid} must fail when its deadline passes while waiting on the row lock, got {outcome:?}"
        );
        let row = read_admission(&pool, RESOURCE, THREAD, &admitted.admission_id)
            .await?
            .ok_or_else(|| io::Error::other("admission vanished"))?;
        assert_eq!(row.state, AdmissionState::EffectStarted);
        assert_eq!(row.effect_lease_expires_at, Some(1));
        assert!(row.settled_at.is_none());
        assert_eq!(scarlett_runtime::pg::scarlett_memory::count_messages(&pool, THREAD, RESOURCE).await?, 0);
        Ok(())
    })
    .await
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL lab: SCARLETT_PG_WORKFLOW_DISPOSABLE_DB=yes + SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn pair_write_is_utc_ordered_under_a_non_utc_session_spanning_a_backward_clock_change()
-> Result<(), Box<dyn Error + Send + Sync>> {
    with_scratch(|pool, options| async move {
        const THREAD: &str = "dst-backward";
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

        // A dedicated pool whose sessions run on America/New_York. US DST ends
        // 2026-11-01 02:00 EDT, clocks fall back to 01:00 EST. The user instant
        // (05:50Z = 01:50 EDT) precedes the assistant instant (06:10Z = 01:10
        // EST) in absolute time, but the local wall clock runs backwards.
        let local_pool = super::queue_pool_options()
            .max_connections(2)
            .after_connect(|conn, _meta| {
                Box::pin(async move {
                    conn.execute("SET TIME ZONE 'America/New_York'").await?;
                    Ok(())
                })
            })
            .connect_with(options.clone())
            .await?;

        let settled = settle_admission_turn(
            &local_pool,
            RESOURCE,
            THREAD,
            &permission,
            &Settlement::Completed {
                detail: json!({"status": "ok"}),
                user: NewMessage {
                    id: "msg-dst-u",
                    thread_id: THREAD,
                    resource_id: RESOURCE,
                    role: "user",
                    content: v2_text_body("dst prompt"),
                    created_at: Some("2026-11-01T05:50:00.000Z"),
                },
                assistant: NewMessage {
                    id: "msg-dst-a",
                    thread_id: THREAD,
                    resource_id: RESOURCE,
                    role: "assistant",
                    content: v2_text_body("dst answer"),
                    created_at: Some("2026-11-01T06:10:00.000Z"),
                },
            },
        )
        .await?;
        assert!(!settled.already_settled);

        let messages = scarlett_runtime::pg::scarlett_memory::list_messages(&local_pool, THREAD, RESOURCE, 0, 10, Order::Asc).await?;
        assert_eq!(messages.len(), 2);
        assert_eq!(
            messages[0]["id"], json!("msg-dst-u"),
            "the zone-less createdAt column must hold explicit UTC so a backward DST transition cannot invert pair order"
        );
        assert_eq!(messages[1]["id"], json!("msg-dst-a"));

        let created_at_user: String =
            sqlx::query_scalar("SELECT \"createdAt\"::text FROM scarlett_messages WHERE id='msg-dst-u'")
                .fetch_one(&local_pool)
                .await?;
        let created_at_assistant: String =
            sqlx::query_scalar("SELECT \"createdAt\"::text FROM scarlett_messages WHERE id='msg-dst-a'")
                .fetch_one(&local_pool)
                .await?;
        assert_eq!(created_at_user, "2026-11-01 05:50:00");
        assert_eq!(created_at_assistant, "2026-11-01 06:10:00");
        local_pool.close().await;
        Ok(())
    })
    .await
}
