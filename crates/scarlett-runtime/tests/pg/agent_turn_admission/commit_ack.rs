use super::*;
use scarlett_runtime::pg::agent_turn_admission::{
    ClaimOutcome, GuardedCheckout, QueueWrite, Settlement, begin_effect, claim_next_turn,
    read_admission, settle_admission_turn,
};
use scarlett_runtime::pg::scarlett_memory::NewMessage;
use serde_json::json;
use sha2::{Digest, Sha256};
use sqlx::{Connection, PgConnection};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// Replicates the production versioned fingerprint for assertion purposes:
/// sha256 over the version byte, the completed marker, and length-prefixed
/// row ids, roles, exact stored content bytes, and normalized UTC
/// milliseconds in user-then-assistant order.
struct FpRow<'a> {
    id: &'a str,
    role: &'a str,
    content: &'a str,
    ms: i64,
}

fn completed_fingerprint(user: FpRow<'_>, assistant: FpRow<'_>) -> Vec<u8> {
    let mut hasher = Sha256::new();
    hasher.update([1u8]);
    hasher.update([1u8]);
    for row in [user, assistant] {
        for field in [
            row.id.as_bytes(),
            row.role.as_bytes(),
            row.content.as_bytes(),
        ] {
            hasher.update((field.len() as u64).to_be_bytes());
            hasher.update(field);
        }
        hasher.update(row.ms.to_be_bytes());
    }
    hasher.finalize().to_vec()
}

/// Where the wire proxy severs the settlement connection.
enum WireCut {
    /// Forward everything until the BEGIN acknowledgement, then cut: the
    /// transaction is still open server-side and rolls back on disconnect.
    AfterBegin,
    /// Let the server commit, swallow the COMMIT acknowledgement, and cut:
    /// durable state exists but the caller never learns it.
    SwallowCommitAck,
}

fn parse_lab_url(lab_url: &str) -> Result<(String, String, String), Box<dyn Error + Send + Sync>> {
    let rest = lab_url
        .strip_prefix("postgres://")
        .ok_or_else(|| io::Error::other("lab URL must be postgres://"))?;
    let (creds, host_and_db) = rest
        .split_once('@')
        .ok_or_else(|| io::Error::other("lab URL must carry credentials"))?;
    let (host_port, db) = host_and_db
        .split_once('/')
        .ok_or_else(|| io::Error::other("lab URL must name a database"))?;
    Ok((creds.to_owned(), host_port.to_owned(), db.to_owned()))
}

/// Spawns a raw TCP splice in front of the lab database that frames the
/// PostgreSQL wire protocol and cuts the client connection at the requested
/// point. The settlement runs through this proxy at the wire level: no
/// alternate SQL path, no simulated receipt.
async fn spawn_wire_proxy(
    lab_url: &str,
    db: &str,
    cut: WireCut,
) -> Result<String, Box<dyn Error + Send + Sync>> {
    let (creds, host_port, _base_db) = parse_lab_url(lab_url)?;
    let host_only = host_port
        .split_once(':')
        .map_or(host_port.clone(), |(host, _)| host.to_owned());
    let listener = tokio::net::TcpListener::bind(format!("{host_only}:0")).await?;
    let proxy_port = listener.local_addr()?.port();
    tokio::spawn(async move {
        let Ok((client, _)) = listener.accept().await else {
            return;
        };
        let Ok(server) = tokio::net::TcpStream::connect(&host_port).await else {
            return;
        };
        let (mut client_read, mut client_write) = tokio::io::split(client);
        let (mut server_read, mut server_write) = tokio::io::split(server);
        let upstream = tokio::spawn(async move {
            let mut buf = [0u8; 8192];
            loop {
                match client_read.read(&mut buf).await {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        if server_write.write_all(&buf[..n]).await.is_err() {
                            break;
                        }
                    }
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
            if header[0] == b'C' {
                let is_begin = payload.starts_with(b"BEGIN");
                let is_commit = payload.starts_with(b"COMMIT");
                match cut {
                    WireCut::AfterBegin if is_begin => {
                        let _ = client_write.write_all(&header).await;
                        let _ = client_write.write_all(&payload).await;
                        let _ = client_write.shutdown().await;
                        break;
                    }
                    WireCut::SwallowCommitAck if is_commit => {
                        let _ = client_write.shutdown().await;
                        break;
                    }
                    _ => {}
                }
            }
            if client_write.write_all(&header).await.is_err()
                || client_write.write_all(&payload).await.is_err()
            {
                break;
            }
        }
        let _ = upstream.await;
    });
    Ok(format!("postgres://{creds}@{host_only}:{proxy_port}/{db}"))
}

async fn proxy_pool(
    lab_url: &str,
    pool: &PgPool,
    cut: WireCut,
) -> Result<PgPool, Box<dyn Error + Send + Sync>> {
    let scratch_db: String = sqlx::query_scalar("SELECT current_database()")
        .fetch_one(pool)
        .await?;
    let proxy_url = spawn_wire_proxy(lab_url, &scratch_db, cut).await?;
    // Plain production-shaped pool: the guarded checkout owns transaction
    // hygiene now, so no after_release rollback crutch is needed here.
    let pool = PgPoolOptions::new()
        .max_connections(2)
        .connect_with(
            sqlx::postgres::PgConnectOptions::from_str(&proxy_url)
                .map_err(|source| io::Error::other(format!("proxy URL rejected: {source}")))?
                .ssl_mode(sqlx::postgres::PgSslMode::Disable),
        )
        .await?;
    Ok(pool)
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL lab: SCARLETT_PG_WORKFLOW_DISPOSABLE_DB=yes + SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn rolled_back_commit_attempt_settles_for_real_on_retry()
-> Result<(), Box<dyn Error + Send + Sync>> {
    with_scratch(|pool, _options| async move {
        const THREAD: &str = "ack-rollback";
        const RESOURCE: &str = "resource-alpha";
        const USER_BODY: &str = "ack prompt";
        const ASSISTANT_BODY: &str = "ack answer";
        const USER_TS: &str = "2026-12-16T10:00:00.000Z";
        const ASSISTANT_TS: &str = "2026-12-16T10:00:01.000Z";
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

        // The production settlement runs through the wire proxy; the
        // connection is cut right after BEGIN, so the server rolls the whole
        // transaction back and nothing is durable.
        let lab_url = std::env::var("SCARLETT_PG_WORKFLOW_TEST_URL")?;
        let proxy = proxy_pool(&lab_url, &pool, WireCut::AfterBegin).await?;
        let first = settle_admission_turn(
            &proxy,
            RESOURCE,
            THREAD,
            &permission,
            &Settlement::Completed {
                detail: json!({"status": "ok"}),
                user: NewMessage {
                    id: "msg-ack-u",
                    thread_id: THREAD,
                    resource_id: RESOURCE,
                    role: "user",
                    content: v2_text_body(USER_BODY),
                    created_at: Some(USER_TS),
                },
                assistant: NewMessage {
                    id: "msg-ack-a",
                    thread_id: THREAD,
                    resource_id: RESOURCE,
                    role: "assistant",
                    content: v2_text_body(ASSISTANT_BODY),
                    created_at: Some(ASSISTANT_TS),
                },
            },
        )
        .await;
        assert!(
            first.is_err(),
            "a cut connection must surface the settlement failure, got {first:?}"
        );
        assert_eq!(
            scarlett_runtime::pg::scarlett_memory::count_messages(&pool, THREAD, RESOURCE).await?,
            0
        );
        let state: String = sqlx::query_scalar(
            "SELECT state FROM scarlett_agent_turn_admissions WHERE admission_id=$1",
        )
        .bind(&admitted.admission_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(
            state, "effect_started",
            "the aborted attempt must leave no receipt"
        );

        // The proven-abort retry settles for real through the production path.
        let settled = settle_admission_turn(
            &pool,
            RESOURCE,
            THREAD,
            &permission,
            &Settlement::Completed {
                detail: json!({"status": "ok"}),
                user: NewMessage {
                    id: "msg-ack-u",
                    thread_id: THREAD,
                    resource_id: RESOURCE,
                    role: "user",
                    content: v2_text_body(USER_BODY),
                    created_at: Some(USER_TS),
                },
                assistant: NewMessage {
                    id: "msg-ack-a",
                    thread_id: THREAD,
                    resource_id: RESOURCE,
                    role: "assistant",
                    content: v2_text_body(ASSISTANT_BODY),
                    created_at: Some(ASSISTANT_TS),
                },
            },
        )
        .await?;
        assert!(!settled.already_settled);
        assert_eq!(settled.state, AdmissionState::Completed);
        assert_eq!(
            scarlett_runtime::pg::scarlett_memory::count_messages(&pool, THREAD, RESOURCE).await?,
            2
        );

        // The stored fingerprint matches the replicated production digest
        // over the exact stored bytes and normalized UTC milliseconds.
        let stored: Vec<u8> = sqlx::query_scalar(
            "SELECT settlement_fingerprint FROM scarlett_agent_turn_admissions WHERE admission_id=$1",
        )
        .bind(&admitted.admission_id)
        .fetch_one(&pool)
        .await?;
        let user_ms = scarlett_runtime::pg::agent_turn_admission::parse_utc_millis(USER_TS)?;
        let assistant_ms =
            scarlett_runtime::pg::agent_turn_admission::parse_utc_millis(ASSISTANT_TS)?;
        assert_eq!(
            stored,
            completed_fingerprint(
                FpRow {
                    id: "msg-ack-u",
                    role: "user",
                    content: v2_text_body(USER_BODY),
                    ms: user_ms,
                },
                FpRow {
                    id: "msg-ack-a",
                    role: "assistant",
                    content: v2_text_body(ASSISTANT_BODY),
                    ms: assistant_ms,
                },
            )
        );
        Ok(())
    })
    .await
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL lab: SCARLETT_PG_WORKFLOW_DISPOSABLE_DB=yes + SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn committed_attempt_with_lost_ack_replays_from_durable_receipt()
-> Result<(), Box<dyn Error + Send + Sync>> {
    with_scratch(|pool, options| async move {
        const THREAD: &str = "ack-lost";
        const RESOURCE: &str = "resource-alpha";
        const USER_BODY: &str = "la prompt";
        const ASSISTANT_BODY: &str = "la answer";
        const USER_TS: &str = "2026-12-16T10:00:00.000Z";
        const ASSISTANT_TS: &str = "2026-12-16T10:00:01.000Z";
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

        // The production settlement commits server-side; the wire proxy
        // swallows the COMMIT acknowledgement and cuts the connection, so
        // the caller sees only a transport error while the receipt is
        // already durable.
        let lab_url = std::env::var("SCARLETT_PG_WORKFLOW_TEST_URL")?;
        let proxy = proxy_pool(&lab_url, &pool, WireCut::SwallowCommitAck).await?;
        let lost = settle_admission_turn(
            &proxy,
            RESOURCE,
            THREAD,
            &permission,
            &Settlement::Completed {
                detail: json!({"status": "ok"}),
                user: NewMessage {
                    id: "msg-la-u",
                    thread_id: THREAD,
                    resource_id: RESOURCE,
                    role: "user",
                    content: v2_text_body(USER_BODY),
                    created_at: Some(USER_TS),
                },
                assistant: NewMessage {
                    id: "msg-la-a",
                    thread_id: THREAD,
                    resource_id: RESOURCE,
                    role: "assistant",
                    content: v2_text_body(ASSISTANT_BODY),
                    created_at: Some(ASSISTANT_TS),
                },
            },
        )
        .await;
        assert!(
            matches!(lost, Err(QueueAdmissionError::LostAck { .. })),
            "a swallowed COMMIT ack must surface as LostAck, got {lost:?}"
        );

        // The conservative retry replays from the durable receipt: no second
        // pair, no new settled_at churn beyond the receipt.
        let retried = settle_admission_turn(
            &pool,
            RESOURCE,
            THREAD,
            &permission,
            &Settlement::Completed {
                detail: json!({"status": "ok"}),
                user: NewMessage {
                    id: "msg-la-u",
                    thread_id: THREAD,
                    resource_id: RESOURCE,
                    role: "user",
                    content: v2_text_body(USER_BODY),
                    created_at: Some(USER_TS),
                },
                assistant: NewMessage {
                    id: "msg-la-a",
                    thread_id: THREAD,
                    resource_id: RESOURCE,
                    role: "assistant",
                    content: v2_text_body(ASSISTANT_BODY),
                    created_at: Some(ASSISTANT_TS),
                },
            },
        )
        .await?;
        assert!(
            retried.already_settled,
            "a committed attempt must replay, not re-settle"
        );
        assert_eq!(retried.state, AdmissionState::Completed);
        assert_eq!(
            scarlett_runtime::pg::scarlett_memory::count_messages(&pool, THREAD, RESOURCE).await?,
            2
        );

        // READ COMMITTED is the isolation the replay contract assumes.
        let isolation: String = sqlx::query_scalar("SHOW default_transaction_isolation")
            .fetch_one(&pool)
            .await?;
        assert_eq!(isolation, "read committed");

        // Primary commit durability: a fresh pool on fresh connections sees
        // the committed receipt and pair.
        let fresh = super::queue_pool_options()
            .max_connections(1)
            .connect_with(options.clone())
            .await?;
        let receipt = read_admission(&fresh, RESOURCE, THREAD, &admitted.admission_id)
            .await?
            .ok_or_else(|| io::Error::other("durable receipt missing from a fresh pool"))?;
        assert_eq!(receipt.state, AdmissionState::Completed);
        assert_eq!(
            scarlett_runtime::pg::scarlett_memory::count_messages(&fresh, THREAD, RESOURCE).await?,
            2
        );

        // A byte-different retry after the lost ack conflicts instead of
        // appending a second transcript.
        let conflicting = settle_admission_turn(
            &pool,
            RESOURCE,
            THREAD,
            &permission,
            &Settlement::Completed {
                detail: json!({"status": "ok"}),
                user: NewMessage {
                    id: "msg-la-u",
                    thread_id: THREAD,
                    resource_id: RESOURCE,
                    role: "user",
                    content: v2_text_body(USER_BODY),
                    created_at: Some(USER_TS),
                },
                assistant: NewMessage {
                    id: "msg-la-a",
                    thread_id: THREAD,
                    resource_id: RESOURCE,
                    role: "assistant",
                    content: v2_text_body("la answer!"),
                    created_at: Some(ASSISTANT_TS),
                },
            },
        )
        .await;
        assert!(
            matches!(conflicting, Err(QueueAdmissionError::ConflictingSettlement)),
            "a byte-different retry must conflict, got {conflicting:?}"
        );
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
async fn cancelled_settlement_leaves_no_partial_state_then_settles_cleanly()
-> Result<(), Box<dyn Error + Send + Sync>> {
    with_scratch(|pool, options| async move {
        const THREAD: &str = "ack-cancel";
        const RESOURCE: &str = "resource-alpha";
        const USER_BODY: &str = "cancel prompt";
        const ASSISTANT_BODY: &str = "cancel answer";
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

        // A blocker connection holds the thread row lock the settlement
        // serializes on, so the production settle parks mid-flight with its
        // pinned transaction open.
        let mut blocker = PgConnection::connect_with(&options.clone()).await?;
        sqlx::query("BEGIN").execute(&mut blocker).await?;
        sqlx::query(r#"SELECT "resourceId" FROM scarlett_threads WHERE id = $1 FOR UPDATE"#)
            .bind(THREAD)
            .execute(&mut blocker)
            .await?;

        // The settle runs on a plainly shaped pool with a recognizable
        // application name so pg_stat_activity identifies its backend.
        const APP_NAME: &str = "ack-cancel-pool";
        let cancel_pool = PgPoolOptions::new()
            .max_connections(2)
            .connect_with(options.clone().application_name(APP_NAME))
            .await?;
        let cancel_pool_for_task = cancel_pool.clone();
        let admission_id = admitted.admission_id.clone();
        let permission_for_task = permission.clone();
        let task = tokio::spawn(async move {
            settle_admission_turn(
                &cancel_pool_for_task,
                RESOURCE,
                THREAD,
                &permission_for_task,
                &Settlement::Completed {
                    detail: json!({"status": "ok"}),
                    user: NewMessage {
                        id: "msg-cancel-u",
                        thread_id: THREAD,
                        resource_id: RESOURCE,
                        role: "user",
                        content: v2_text_body(USER_BODY),
                        created_at: Some("2026-12-16T10:00:00.000Z"),
                    },
                    assistant: NewMessage {
                        id: "msg-cancel-a",
                        thread_id: THREAD,
                        resource_id: RESOURCE,
                        role: "assistant",
                        content: v2_text_body(ASSISTANT_BODY),
                        created_at: Some("2026-12-16T10:00:01.000Z"),
                    },
                },
            )
            .await
        });

        // Wait until the settlement actually parks: an open transaction
        // waiting on the thread row lock. A fixed sleep would race the
        // checkout and the lock alike.
        let park_deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
        let mut parked_pid: Option<i64> = None;
        while std::time::Instant::now() < park_deadline {
            let pid: Option<i64> = sqlx::query_scalar(
                "SELECT pg_backend_pid()::bigint FROM pg_stat_activity \
                 WHERE datname = current_database() \
                   AND application_name = $1 \
                   AND state = 'active' \
                   AND wait_event_type = 'Lock' \
                   AND xact_start IS NOT NULL",
            )
            .bind(APP_NAME)
            .fetch_optional(&pool)
            .await?;
            if let Some(pid) = pid {
                parked_pid = Some(pid);
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        let parked_pid = parked_pid.ok_or_else(|| {
            io::Error::other(
                "settlement never parked on the thread row lock with an open transaction",
            )
        })?;

        // Cancel the caller mid-flight. The guarded checkout must not come
        // back to the pool open.
        task.abort();
        let _ = task.await;

        // No backend of the settle pool may sit idle in transaction: the
        // cancelled checkout was closed, not returned open.
        let idle_deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        let mut idle_count = i64::MAX;
        while std::time::Instant::now() < idle_deadline {
            let count: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM pg_stat_activity \
                 WHERE datname = current_database() \
                   AND application_name = $1 \
                   AND state = 'idle in transaction'",
            )
            .bind(APP_NAME)
            .fetch_one(&pool)
            .await?;
            idle_count = count;
            if count == 0 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        assert_eq!(
            idle_count, 0,
            "a cancelled settle must leave no open transaction on a pooled backend"
        );

        // No partial state: the receipt is untouched and no pair landed.
        let state: String = sqlx::query_scalar(
            "SELECT state FROM scarlett_agent_turn_admissions WHERE admission_id=$1",
        )
        .bind(&admission_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(
            state, "effect_started",
            "a cancelled settle must leave the receipt parked"
        );
        assert_eq!(
            scarlett_runtime::pg::scarlett_memory::count_messages(&pool, THREAD, RESOURCE).await?,
            0
        );
        sqlx::query("COMMIT").execute(&mut blocker).await?;
        // The retry settles cleanly through the same pool whose cancelled
        // checkout was closed: a fresh backend runs it.
        let settled = settle_admission_turn(
            &cancel_pool,
            RESOURCE,
            THREAD,
            &permission,
            &Settlement::Completed {
                detail: json!({"status": "ok"}),
                user: NewMessage {
                    id: "msg-cancel-u",
                    thread_id: THREAD,
                    resource_id: RESOURCE,
                    role: "user",
                    content: v2_text_body(USER_BODY),
                    created_at: Some("2026-12-16T10:00:00.000Z"),
                },
                assistant: NewMessage {
                    id: "msg-cancel-a",
                    thread_id: THREAD,
                    resource_id: RESOURCE,
                    role: "assistant",
                    content: v2_text_body(ASSISTANT_BODY),
                    created_at: Some("2026-12-16T10:00:01.000Z"),
                },
            },
        )
        .await?;
        assert!(!settled.already_settled);
        assert_eq!(settled.state, AdmissionState::Completed);
        assert_eq!(
            scarlett_runtime::pg::scarlett_memory::count_messages(&pool, THREAD, RESOURCE).await?,
            2
        );

        // The closed checkout must not be reused: the retry ran on a fresh
        // backend than the cancelled one.
        let retry_pid: i64 = sqlx::query_scalar("SELECT pg_backend_pid()::bigint")
            .fetch_one(&cancel_pool)
            .await?;
        assert_ne!(
            retry_pid, parked_pid,
            "the cancelled checkout must be closed, not reused"
        );
        cancel_pool.close().await;
        Ok(())
    })
    .await
}

/// Full-duplex wire capture: forwards every frame and records the client's
/// Parse statements plus the server's DataRow values for the SHOW probes the
/// production transaction runs inside itself.
fn find_subseq(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

async fn spawn_capture_proxy(
    lab_url: &str,
    db: &str,
) -> Result<
    (
        String,
        tokio::sync::mpsc::UnboundedReceiver<(String, String)>,
    ),
    Box<dyn Error + Send + Sync>,
> {
    let (creds, host_port, _base_db) = parse_lab_url(lab_url)?;
    let host_only = host_port
        .split_once(':')
        .map_or(host_port.clone(), |(host, _)| host.to_owned());
    let listener = tokio::net::TcpListener::bind(format!("{host_only}:0")).await?;
    let proxy_port = listener.local_addr()?.port();
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    tokio::spawn(async move {
        let Ok((client, _)) = listener.accept().await else {
            return;
        };
        let Ok(server) = tokio::net::TcpStream::connect(&host_port).await else {
            return;
        };
        let (mut client_read, mut client_write) = tokio::io::split(client);
        let (mut server_read, mut server_write) = tokio::io::split(server);
        let mut pending_show: Option<String> = None;
        let mut client_buf = [0u8; 8192];
        let mut client_acc: Vec<u8> = Vec::new();
        let mut header = [0u8; 5];
        loop {
            tokio::select! {
                read = client_read.read(&mut client_buf) => {
                    let n = match read {
                        Ok(0) => break,
                        Err(_) => break,
                        Ok(n) => n,
                    };
                    client_acc.extend_from_slice(&client_buf[..n]);
                    // Marker scan over the accumulated client stream: the
                    // statement text appears as a NUL-terminated string inside
                    // the Parse frame regardless of where chunk boundaries
                    // fall. A 64-byte lookback catches markers split across
                    // two reads.
                    let scan_from = client_acc.len().saturating_sub(64 + n);
                    let window = &client_acc[scan_from..];
                    if let Some(_pos) = find_subseq(window, b"SHOW transaction_isolation") {
                        pending_show = Some("transaction_isolation".to_owned());
                    } else if let Some(_pos) = find_subseq(window, b"SHOW synchronous_commit") {
                        pending_show = Some("synchronous_commit".to_owned());
                    } else if let Some(pos) = find_subseq(window, b"BEGIN ISOLATION LEVEL") {
                        let end = (pos + 64).min(window.len());
                        let stmt = &window[pos..end];
                        let stmt = &stmt[..stmt.iter().position(|b| *b == 0).unwrap_or(stmt.len())];
                        let _ = tx.send((
                            "begin_statement".to_owned(),
                            String::from_utf8_lossy(stmt).into_owned(),
                        ));
                    }

                    if server_write.write_all(&client_buf[..n]).await.is_err() { break; }
                }
                head = server_read.read_exact(&mut header) => {
                    if head.is_err() { break }
                    let len = u32::from_be_bytes([header[1], header[2], header[3], header[4]]) as usize;
                    if len < 4 { break; }
                    let mut payload = vec![0u8; len - 4];
                    if server_read.read_exact(&mut payload).await.is_err() { break; }
                    if header[0] == b'D'

                        && let Some(key) = pending_show.take()
                            && payload.len() >= 6 {
                                let vlen = u32::from_be_bytes([payload[2], payload[3], payload[4], payload[5]]) as usize;
                                if payload.len() >= 6 + vlen {
                                    let value = String::from_utf8_lossy(&payload[6..6 + vlen]).into_owned();
                                    let _ = tx.send((key, value));
                                }
                            }
                    if client_write.write_all(&header).await.is_err()
                        || client_write.write_all(&payload).await.is_err()
                    { break; }
                }
            }
        }
    });
    Ok((
        format!("postgres://{creds}@{host_only}:{proxy_port}/{db}"),
        rx,
    ))
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL lab: SCARLETT_PG_WORKFLOW_DISPOSABLE_DB=yes + SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn whitespace_only_retry_conflicts_with_committed_receipt()
-> Result<(), Box<dyn Error + Send + Sync>> {
    with_scratch(|pool, _options| async move {
        const THREAD: &str = "ack-whitespace";
        const RESOURCE: &str = "resource-alpha";
        const USER_TS: &str = "2026-12-16T10:00:00.000Z";
        const ASSISTANT_TS: &str = "2026-12-16T10:00:01.000Z";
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

        let first = settle_admission_turn(
            &pool,
            RESOURCE,
            THREAD,
            &permission,
            &Settlement::Completed {
                detail: json!({"status": "ok"}),
                user: NewMessage {
                    id: "msg-ws-u",
                    thread_id: THREAD,
                    resource_id: RESOURCE,
                    role: "user",
                    content: v2_text_body("ws prompt"),
                    created_at: Some(USER_TS),
                },
                assistant: NewMessage {
                    id: "msg-ws-a",
                    thread_id: THREAD,
                    resource_id: RESOURCE,
                    role: "assistant",
                    content: v2_text_body("ws answer "),
                    created_at: Some(ASSISTANT_TS),
                },
            },
        )
        .await?;
        assert!(!first.already_settled);
        assert_eq!(first.state, AdmissionState::Completed);

        // Same detail, same roles, same ids: only the assistant bytes differ
        // by one trailing space. The mirror fence passes both; the durable
        // fingerprint is byte-exact, so the retry must conflict, not replay.
        let retry = settle_admission_turn(
            &pool,
            RESOURCE,
            THREAD,
            &permission,
            &Settlement::Completed {
                detail: json!({"status": "ok"}),
                user: NewMessage {
                    id: "msg-ws-u",
                    thread_id: THREAD,
                    resource_id: RESOURCE,
                    role: "user",
                    content: v2_text_body("ws prompt"),
                    created_at: Some(USER_TS),
                },
                assistant: NewMessage {
                    id: "msg-ws-a",
                    thread_id: THREAD,
                    resource_id: RESOURCE,
                    role: "assistant",
                    content: v2_text_body("ws answer"),
                    created_at: Some(ASSISTANT_TS),
                },
            },
        )
        .await;
        assert!(
            matches!(retry, Err(QueueAdmissionError::ConflictingSettlement)),
            "a whitespace-only divergence must conflict with the committed receipt, got {retry:?}"
        );

        // The committed bytes are untouched by the rejected retry.
        let stored_assistant: String =
            sqlx::query_scalar("SELECT content FROM scarlett_messages WHERE id='msg-ws-a'")
                .fetch_one(&pool)
                .await?;
        assert_eq!(stored_assistant, v2_text_body("ws answer "));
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
async fn settlement_pins_read_committed_and_synchronous_commit_on_the_wire()
-> Result<(), Box<dyn Error + Send + Sync>> {
    with_scratch(|pool, options| async move {
        const THREAD: &str = "ack-pin";
        const RESOURCE: &str = "resource-alpha";
        // Hostile database defaults: the pin must demonstrably override them.
        let scratch_db = options
            .get_database()
            .ok_or_else(|| io::Error::other("scratch database missing from options"))?;
        sqlx::query(&format!(
            "ALTER DATABASE \"{scratch_db}\" SET default_transaction_isolation TO 'serializable'"
        ))
        .execute(&pool)
        .await?;
        sqlx::query(&format!(
            "ALTER DATABASE \"{scratch_db}\" SET synchronous_commit TO 'off'"
        ))
        .execute(&pool)
        .await?;
        let hostile: (String, String) = sqlx::query_as(
            "SELECT current_setting('default_transaction_isolation'), current_setting('synchronous_commit')",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(hostile.0, "serializable");
        assert_eq!(hostile.1, "off");

        // A fresh connection pool picks up the hostile database defaults.
        let lab_url = std::env::var("SCARLETT_PG_WORKFLOW_TEST_URL")?;
        let (proxy_url, mut rx) = spawn_capture_proxy(&lab_url, scratch_db).await?;
        // The capture proxy forwards exactly one connection; the pool-reset
        // ROLLBACK on release kills it mid-test, so this pool stays plain.
        // Statement caching off: sqlx would reuse the prepared SHOW
        // synchronous_commit statement and skip the Parse frame the marker
        // scan keys on, hiding the in-transaction capture. One connection:
        // the proxy forwards exactly one, so a second pool connection would
        // stall in the accept backlog.
        let capture = PgPoolOptions::new()
            .max_connections(1)
            .connect_with(
                sqlx::postgres::PgConnectOptions::from_str(&proxy_url)?
                    .ssl_mode(sqlx::postgres::PgSslMode::Disable)
                    .statement_cache_capacity(0),
            )
            .await?;
        let hostile_check: (String, String) = sqlx::query_as(
            "SELECT current_setting('default_transaction_isolation'), current_setting('synchronous_commit')",
        )
        .fetch_one(&capture)
        .await?;
        assert_eq!(hostile_check.0, "serializable");
        assert_eq!(hostile_check.1, "off");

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

        // The production settlement runs through the capture proxy against
        // the hostile defaults.

        let settled = settle_admission_turn(
            &capture,
            RESOURCE,
            THREAD,
            &permission,
            &Settlement::Completed {
                detail: json!({"status": "ok"}),
                user: NewMessage {
                    id: "msg-pin-u",
                    thread_id: THREAD,
                    resource_id: RESOURCE,
                    role: "user",
                    content: v2_text_body("pin prompt"),
                    created_at: Some("2026-12-16T10:00:00.000Z"),
                },
                assistant: NewMessage {
                    id: "msg-pin-a",
                    thread_id: THREAD,
                    resource_id: RESOURCE,
                    role: "assistant",
                    content: v2_text_body("pin answer"),
                    created_at: Some("2026-12-16T10:00:01.000Z"),
                },
            },
        )
        .await?;
        assert_eq!(settled.state, AdmissionState::Completed);

        // The server's own in-transaction SHOW responses prove what ran:
        // READ COMMITTED despite the serializable default, synchronous_commit
        // floored from the hostile "off" to remote_write.
        // Last-wins: the in-transaction probe reports the hostile "off", the
        // capture after the floor reports what actually ran.
        let mut isolation_seen: Option<String> = None;
        let mut durability_seen: Option<String> = None;
        let mut begin_statement: Option<String> = None;
        while let Ok((key, value)) = rx.try_recv() {
            match key.as_str() {
                "transaction_isolation" => isolation_seen = Some(value),
                "synchronous_commit" => durability_seen = Some(value),
                "begin_statement" => begin_statement = Some(value),
                _ => {}
            }
        }
        assert_eq!(
            begin_statement.as_deref(),
            Some("BEGIN ISOLATION LEVEL READ COMMITTED READ WRITE"),
            "the client must send the pinned BEGIN on the wire"
        );
        assert_eq!(
            isolation_seen.as_deref(),
            Some("read committed"),
            "the pinned transaction must report read committed on the wire"
        );
        assert_eq!(
            durability_seen.as_deref(),
            Some("remote_write"),
            "synchronous_commit must be floored to remote_write on the wire"
        );

        // QueueWrite exposes the same captured values to production callers,
        // opened on a guarded checkout of the capture pool.
        let mut checkout = GuardedCheckout::new(capture.acquire().await?);
        let write = QueueWrite::open(&mut checkout.conn).await?;
        assert_eq!(write.pinned_isolation(), "read committed");
        assert_eq!(write.pinned_durability(), "remote_write");
        write.commit().await?;
        checkout.finalize();
        // The guarded checkout must release the single pooled connection
        // before the next acquire on the capture pool.
        drop(checkout);

        // SET LOCAL is transaction-scoped: the session the connection carries
        // back to the pool is exactly what it arrived with.
        let restored: String = sqlx::query_scalar("SHOW synchronous_commit")
            .fetch_one(&capture)
            .await?;
        assert_eq!(restored, "off", "the floor must not leak past the transaction");

        // A byte-different retry conflicts and rolls the pinned transaction
        // back cleanly; the session must be restored afterwards too.
        let conflicting = settle_admission_turn(
            &capture,
            RESOURCE,
            THREAD,
            &permission,
            &Settlement::Completed {
                detail: json!({"status": "ok"}),
                user: NewMessage {
                    id: "msg-pin-u",
                    thread_id: THREAD,
                    resource_id: RESOURCE,
                    role: "user",
                    content: v2_text_body("pin prompt"),
                    created_at: Some("2026-12-16T10:00:00.000Z"),
                },
                assistant: NewMessage {
                    id: "msg-pin-a",
                    thread_id: THREAD,
                    resource_id: RESOURCE,
                    role: "assistant",
                    content: v2_text_body("pin answer!"),
                    created_at: Some("2026-12-16T10:00:01.000Z"),
                },
            },
        )
        .await;
        assert!(
            matches!(conflicting, Err(QueueAdmissionError::ConflictingSettlement)),
            "a byte-different retry after a committed settle must conflict, got {conflicting:?}"
        );
        let restored_after_rollback: String = sqlx::query_scalar("SHOW synchronous_commit")
            .fetch_one(&capture)
            .await?;
        assert_eq!(
            restored_after_rollback, "off",
            "a rolled-back pinned transaction must restore the session too"
        );

        // And the settlement landed durably on the direct pool.
        let state: String = sqlx::query_scalar(
            "SELECT state FROM scarlett_agent_turn_admissions WHERE admission_id=$1",
        )
        .bind(&admitted.admission_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(state, "completed");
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
async fn durability_floor_matrix_floors_weaker_values_and_restores_sessions()
-> Result<(), Box<dyn Error + Send + Sync>> {
    with_scratch_options(
        PgPoolOptions::new().max_connections(1),
        |pool, options| async move {
            // Hostile isolation default: every row must prove the pinned
            // BEGIN overrides it.
            let scratch_db = options
                .get_database()
                .ok_or_else(|| io::Error::other("scratch database missing from options"))?;
            sqlx::query(&format!(
                "ALTER DATABASE \"{scratch_db}\" SET default_transaction_isolation TO 'serializable'"
            ))
            .execute(&pool)
            .await?;
            // (database default, expected in-transaction value). The floor
            // raises only weaker settings; stronger ones stay in force.
            let rows = [
                ("off", "remote_write"),
                ("local", "remote_write"),
                ("remote_write", "remote_write"),
                ("on", "on"),
                ("remote_apply", "remote_apply"),
            ];
            for (default_value, expected) in rows {
                sqlx::query(&format!(
                    "ALTER DATABASE \"{scratch_db}\" SET synchronous_commit TO '{default_value}'"
                ))
                .execute(&pool)
                .await?;
                // A fresh pool per row: database defaults apply to new sessions.
                let row_pool = PgPoolOptions::new()
                    .max_connections(1)
                    .connect_with(options.clone())
                    .await?;
                let session_default: String =
                    sqlx::query_scalar("SHOW synchronous_commit")
                        .fetch_one(&row_pool)
                        .await?;
                assert_eq!(
                    session_default, default_value,
                    "database default did not apply to the fresh pool"
                );

                let restored: String = {
                    let mut checkout = GuardedCheckout::new(row_pool.acquire().await?);
                    let write = QueueWrite::open(&mut checkout.conn).await?;
                    assert_eq!(
                        write.pinned_isolation(),
                        "read committed",
                        "pinned BEGIN must override the serializable default for {default_value}"
                    );
                    assert_eq!(
                        write.pinned_durability(),
                        expected,
                        "floor expectation for database default {default_value}"
                    );
                    write.rollback().await?;
                    checkout.finalize();
                    // The guarded checkout must release the single pooled
                    // connection before the next acquire on this pool.
                    drop(checkout);
                    sqlx::query_scalar("SHOW synchronous_commit")
                        .fetch_one(&row_pool)
                        .await?
                };
                // SET LOCAL is transaction-scoped: rollback restores the
                // session value exactly.
                assert_eq!(
                    restored, default_value,
                    "rollback must restore the session for {default_value}"
                );

                // The commit path floors identically and restores identically.
                let restored_after_commit: String = {
                    let mut checkout_commit = GuardedCheckout::new(row_pool.acquire().await?);
                    let write_commit = QueueWrite::open(&mut checkout_commit.conn).await?;
                    assert_eq!(
                        write_commit.pinned_durability(),
                        expected,
                        "commit path floor for {default_value}"
                    );
                    write_commit.commit().await?;
                    checkout_commit.finalize();
                    drop(checkout_commit);
                    sqlx::query_scalar("SHOW synchronous_commit")
                        .fetch_one(&row_pool)
                        .await?
                };
                assert_eq!(
                    restored_after_commit, default_value,
                    "commit must restore the session for {default_value}"
                );
                row_pool.close().await;
            }
            Ok(())
        },
    )
    .await
}
