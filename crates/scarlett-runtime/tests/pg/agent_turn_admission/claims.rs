use super::*;
use scarlett_runtime::pg::agent_turn_admission::{
    ClaimOutcome, Settlement, begin_effect, claim_next_turn, settle_admission_turn,
    thread_admission_depth,
};
use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// Builds a one-connection proxy which forwards the claim through PostgreSQL
/// and cuts the client after the server's COMMIT CommandComplete. This models
/// a durable reservation whose acknowledgement never reaches its dead owner.
async fn lost_commit_ack_pool(
    lab_url: &str,
    pool: &PgPool,
) -> Result<PgPool, Box<dyn Error + Send + Sync>> {
    let rest = lab_url
        .strip_prefix("postgres://")
        .ok_or_else(|| io::Error::other("lab URL must use postgres://"))?;
    let (credentials, host_and_db) = rest
        .split_once('@')
        .ok_or_else(|| io::Error::other("lab URL must carry credentials"))?;
    let (host_port, _) = host_and_db
        .split_once('/')
        .ok_or_else(|| io::Error::other("lab URL must name a database"))?;
    let host_port = if host_port.starts_with('[') && host_port.ends_with(']') {
        format!("{host_port}:5432")
    } else if host_port.starts_with('[') || host_port.rsplit_once(':').is_some() {
        host_port.to_owned()
    } else {
        format!("{host_port}:5432")
    };
    let database: String = sqlx::query_scalar("SELECT current_database()")
        .fetch_one(pool)
        .await?;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let proxy_port = listener.local_addr()?.port();
    let server_address = host_port.to_owned();
    tokio::spawn(async move {
        let Ok((client, _)) = listener.accept().await else {
            return;
        };
        let Ok(server) = tokio::net::TcpStream::connect(&server_address).await else {
            return;
        };
        let (mut client_read, mut client_write) = tokio::io::split(client);
        let (mut server_read, mut server_write) = tokio::io::split(server);
        let upstream = tokio::spawn(async move {
            let mut buffer = [0u8; 8192];
            loop {
                match client_read.read(&mut buffer).await {
                    Ok(0) | Err(_) => break,
                    Ok(read) if server_write.write_all(&buffer[..read]).await.is_err() => break,
                    Ok(_) => {}
                }
            }
            let _ = server_write.shutdown().await;
        });
        let mut header = [0u8; 5];
        while server_read.read_exact(&mut header).await.is_ok() {
            let len = u32::from_be_bytes([header[1], header[2], header[3], header[4]]) as usize;
            if len < 4 {
                break;
            }
            let mut payload = vec![0u8; len - 4];
            if server_read.read_exact(&mut payload).await.is_err() {
                break;
            }
            if header[0] == b'C' && payload.starts_with(b"COMMIT") {
                let _ = client_write.shutdown().await;
                break;
            }
            if client_write.write_all(&header).await.is_err()
                || client_write.write_all(&payload).await.is_err()
            {
                break;
            }
        }
        let _ = upstream.await;
    });
    let proxy_url = format!("postgres://{credentials}@127.0.0.1:{proxy_port}/{database}");
    let options = PgConnectOptions::from_str(&proxy_url)
        .map_err(|source| io::Error::other(format!("proxy URL rejected: {source}")))?
        .ssl_mode(sqlx::postgres::PgSslMode::Disable);
    Ok(PgPoolOptions::new()
        .max_connections(2)
        .connect_with(options)
        .await?)
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL lab: SCARLETT_PG_WORKFLOW_DISPOSABLE_DB=yes + SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn simultaneous_claims_yield_one_reservation_and_one_already_reserved()
-> Result<(), Box<dyn Error + Send + Sync>> {
    with_scratch(|pool, _options| async move {
        const THREAD: &str = "simultaneous-claims";
        const RESOURCE: &str = "resource-alpha";
        scarlett_runtime::pg::scarlett_memory::ensure_thread(&pool, THREAD, RESOURCE).await?;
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
        scarlett_runtime::pg::scarlett_memory::ensure_thread(&pool, THREAD, RESOURCE).await?;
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
async fn death_after_durable_claim_lost_ack_fresh_pool_takes_over_at_higher_generation()
-> Result<(), Box<dyn Error + Send + Sync>> {
    with_scratch(|pool, options| async move {
        const THREAD: &str = "death-takeover";
        const RESOURCE: &str = "resource-alpha";
        scarlett_runtime::pg::scarlett_memory::ensure_thread(&pool, THREAD, RESOURCE).await?;
        let admitted = admit(&pool, THREAD, RESOURCE, json!({"turn": 1})).await?;

        // Cut the real adapter's connection after PostgreSQL commits the
        // reservation but before the COMMIT acknowledgement reaches the
        // claimant. The caller sees an ambiguous commit and dies without an
        // in-memory claim result; the durable reservation is all that remains.
        let lab_url = std::env::var("SCARLETT_PG_WORKFLOW_TEST_URL")?;
        let claim_pool = lost_commit_ack_pool(&lab_url, &pool).await?;
        let lost_ack = claim_next_turn(&claim_pool, RESOURCE, THREAD, "owner-1", 1_000).await;
        assert!(
            matches!(
                lost_ack,
                Err(QueueAdmissionError::Sql {
                    operation: "commit_claim",
                    ..
                })
            ),
            "a committed claim with a cut COMMIT acknowledgement must surface an ambiguous commit, got {lost_ack:?}"
        );
        claim_pool.close().await;

        // A completely fresh pool (not the claimant's pool) proves the claim
        // is durable, expires its lease, and performs the takeover.
        let fresh = super::queue_pool_options()
            .max_connections(2)
            .connect_with(options)
            .await?;
        let durable = read_admission(&fresh, RESOURCE, THREAD, &admitted.admission_id)
            .await?
            .ok_or_else(|| io::Error::other("durable reservation missing after lost ack"))?;
        assert_eq!(durable.state, AdmissionState::Reserved);
        assert_eq!(durable.generation, 1);

        // The holder dies before any begin_effect or settlement: the reserve
        // lease lapses with the claim still the last durable write.
        expire_reserve_lease(&fresh, &admitted.admission_id).await?;

        // Take over the durable reservation: same admission id, higher
        // generation, new owner, reclaim reported.
        let takeover = claim_next_turn(&fresh, RESOURCE, THREAD, "owner-2", 600_000).await?;
        let ClaimOutcome::Claimed(row, reclaimed) = takeover else {
            return Err(io::Error::other(format!("expected takeover Claimed, got {takeover:?}")).into());
        };
        assert!(
            reclaimed,
            "a fresh-pool takeover of an expired reservation must report reclaim"
        );
        assert_eq!(row.admission_id, admitted.admission_id);
        assert_eq!(
            row.generation, 2,
            "takeover must advance generation past the dead holder's"
        );
        assert_eq!(row.state, AdmissionState::Reserved);

        // The dead holder resuming at the old generation is refused before
        // any effect or completion can happen, even with identical intent.
        let stale = begin_effect(
            &fresh,
            RESOURCE,
            THREAD,
            &admitted.admission_id,
            1,
            "owner-1",
            600_000,
        )
        .await;
        let Err(QueueAdmissionError::StaleGeneration { expected, found }) = stale else {
            return Err(io::Error::other(format!(
                "expected StaleGeneration from the dead holder, got {:?}",
                stale.as_ref().err()
            ))
            .into());
        };
        assert_eq!(expected, 1);
        assert_eq!(found, 2);

        // Exactly one current result: the takeover owner begins, settles the
        // single pair, and the thread is left with that one terminal result -
        // no second claim, no residual depth, exactly one transcript pair.
        let permission = begin_effect(
            &fresh,
            RESOURCE,
            THREAD,
            &admitted.admission_id,
            2,
            "owner-2",
            600_000,
        )
        .await?;
        let settled = settle_admission_turn(
            &fresh,
            RESOURCE,
            THREAD,
            &permission,
            &Settlement::Completed {
                detail: json!({"status": "ok"}),
                user: scarlett_memory::NewMessage {
                    id: "msg-dt-u",
                    thread_id: THREAD,
                    resource_id: RESOURCE,
                    role: "user",
                    content: v2_text_body("takeover prompt"),
                    created_at: Some("2026-12-16T11:00:00.000Z"),
                },
                assistant: scarlett_memory::NewMessage {
                    id: "msg-dt-a",
                    thread_id: THREAD,
                    resource_id: RESOURCE,
                    role: "assistant",
                    content: v2_text_body("takeover answer"),
                    created_at: Some("2026-12-16T11:00:01.000Z"),
                },
            },
        )
        .await?;
        assert!(!settled.already_settled);
        assert_eq!(settled.state, AdmissionState::Completed);
        assert_eq!(settled.admission_id, admitted.admission_id);
        assert_eq!(
            scarlett_memory::count_messages(&fresh, THREAD, RESOURCE).await?,
            2,
            "exactly one user/assistant pair may exist after the takeover settles"
        );
        assert_eq!(thread_admission_depth(&fresh, RESOURCE, THREAD).await?, 0);
        let after = claim_next_turn(&fresh, RESOURCE, THREAD, "owner-3", 600_000).await?;
        assert!(
            matches!(after, ClaimOutcome::NothingToClaim),
            "the single terminal result must leave nothing claimable, got {after:?}"
        );
        fresh.close().await;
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
        scarlett_runtime::pg::scarlett_memory::ensure_thread(&pool, THREAD, RESOURCE).await?;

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
                r#"SELECT "resourceId" FROM scarlett_threads WHERE id = $1 FOR UPDATE NOWAIT"#,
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
