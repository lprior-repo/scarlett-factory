//! Durable per-thread admission queue integration tests against real
//! independent PostgreSQL databases. Every test owns a scratch database cut
//! from the explicitly enabled disposable database URL, then drives the storage contract with
//! deterministic deadline overrides instead of sleeps. The scarlett_threads and scarlett_messages shape comes from
//! the in-tree memory_threads_ddl fixture; the admission schema itself is
//! bootstrapped through ensure_admission_schema so the guard trigger and the
//! partial uniqueness indexes are exactly what production creates.
//!
//! Test bodies live in nested modules under tests/agent_turn_admission/,
//! grouped by surface: claims, effect expiry, resource scope, transfer guard,
//! settlement, projection, retry keys, capacity, pagination, validations, and
//! schema installation. The shared scratch harness stays in this root file.

use std::error::Error;
use std::future::Future;
use std::io;
use std::str::FromStr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use scarlett_runtime::pg::agent_turn_admission::{
    AdmissionReceipt, AdmissionRequest, AdmissionState, QueueAdmissionError, RedactedAdmission,
    admit_turn, ensure_admission_schema, read_admission,
};
use scarlett_runtime::pg::scarlett_memory;
use serde_json::Value;
use sqlx::{Connection, PgConnection, PgPool, postgres::PgConnectOptions, postgres::PgPoolOptions};

#[path = "agent_turn_admission/body_validation.rs"]
mod body_validation;
#[path = "agent_turn_admission/capacity.rs"]
mod capacity;
#[path = "agent_turn_admission/claims.rs"]
mod claims;
#[path = "agent_turn_admission/commit_ack.rs"]
mod commit_ack;
#[path = "agent_turn_admission/deadline_races.rs"]
mod deadline_races;
#[path = "agent_turn_admission/deletion_concurrency.rs"]
mod deletion_concurrency;
#[path = "agent_turn_admission/effect_expiry.rs"]
mod effect_expiry;
#[path = "agent_turn_admission/install_concurrent.rs"]
mod install_concurrent;
#[path = "agent_turn_admission/pagination.rs"]
mod pagination;
#[path = "agent_turn_admission/projection.rs"]
mod projection;
#[path = "agent_turn_admission/replay_divergence.rs"]
mod replay_divergence;
#[path = "agent_turn_admission/resource_scope.rs"]
mod resource_scope;
#[path = "agent_turn_admission/retry.rs"]
mod retry;
#[path = "agent_turn_admission/schema_install.rs"]
mod schema_install;
#[path = "agent_turn_admission/settlement.rs"]
mod settlement;
#[path = "agent_turn_admission/transfer_guard.rs"]
mod transfer_guard;
#[path = "agent_turn_admission/transfer_helpers.rs"]
mod transfer_helpers;
#[path = "agent_turn_admission/upgrade_populated.rs"]
mod upgrade_populated;
#[path = "agent_turn_admission/validations.rs"]
mod validations;

static NEXT_SCRATCH_SEQ: AtomicU64 = AtomicU64::new(0);

/// Queue transactions must never return to the pool open: a settle task
/// aborted mid-flight would otherwise leave a backend parked on the thread
/// row lock with an open transaction, deadlocking the next acquirer. Roll
/// back on release so every returned connection starts clean.
fn queue_pool_options() -> PgPoolOptions {
    PgPoolOptions::new().after_release(|conn, _meta| {
        Box::pin(async move {
            let _ = sqlx::query("ROLLBACK").execute(&mut *conn).await;
            Ok(false)
        })
    })
}

async fn with_scratch<F, Fut>(body: F) -> Result<(), Box<dyn Error + Send + Sync>>
where
    F: FnOnce(PgPool, PgConnectOptions) -> Fut,
    Fut: Future<Output = Result<(), Box<dyn Error + Send + Sync>>> + Send + 'static,
{
    with_scratch_options(queue_pool_options().max_connections(4), body).await
}

/// Runs one scratch database on a caller-chosen pool shape. Tests that must
/// exercise the plain production return-to-pool path pass plain options here;
/// the after_release rollback crutch stays available via `queue_pool_options`.
async fn with_scratch_options<F, Fut>(
    pool_options: PgPoolOptions,
    body: F,
) -> Result<(), Box<dyn Error + Send + Sync>>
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
        let pool_result = pool_options.connect_with(options.clone()).await;
        match pool_result {
            Ok(pool) => {
                let inner = async {
                    sqlx::raw_sql(crate::support::MEMORY_THREADS_SCHEMA)
                        .execute(&pool)
                        .await?;
                    sqlx::query(crate::support::THREAD_STATE_DDL)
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
        }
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
        "UPDATE scarlett_agent_turn_admissions SET lease_expires_at = lease_expires_at - 600_000 \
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
        "UPDATE scarlett_agent_turn_admissions SET effect_lease_expires_at = effect_lease_expires_at - 600_000 \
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
        scarlett_memory::count_messages(pool, thread_id, resource_id).await?,
        expected_message_count,
        "a failed settlement append must leave the transcript exactly as it was"
    );
    Ok(())
}

/// The exact queued v2 transcript body production writers store: format 2,
/// string content mirror, one text part. Byte-stable so tests can assert the
/// stored `content::text` equals the bytes that were hashed into the receipt.
fn v2_text_body(text: &str) -> &'static str {
    Box::leak(
        format!(
            r#"{{"format":2,"content":"{text}","parts":[{{"type":"text","text":"{text}","createdAt":1765872000000}}]}}"#
        )
        .into_boxed_str(),
    )
}
