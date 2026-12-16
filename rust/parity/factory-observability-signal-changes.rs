//! Versioned outbox install for the native signal-change feed on
//! public.scarlett_observability_events (metric/log/score/feedback rows).
//!
//! The first install runs as one transaction: a dedicated advisory lock serializes
//! concurrent instances, the catalog probe is re-checked inside that lock before any
//! table lock is taken, and ACCESS EXCLUSIVE on scarlett_observability_events blocks
//! concurrent signal writes while the migration SQL installs the outbox table,
//! indexes, trigger function, and the deterministic one-time backfill. Ordinary
//! startups take a catalog-only probe and never touch writer locks.
#![deny(clippy::unwrap_used, clippy::expect_used)]

use sqlx::PgPool;

/// Dedicated advisory lock serializing signal-changes installs across instances.
/// Distinct from fresh_schema's startup lock (7_214_013_107) and the span-changes
/// install lock (7_214_013_108) so the three never nest in reverse order;
/// overlapping fresh_schema DDL and this install serialize on the table lock instead.
const SIGNAL_CHANGES_INSTALL_LOCK: i64 = 7_214_013_109;

const INSTALL_SQL: &str = include_str!("factory-observability-signal-changes.sql");

/// Catalog-only probe: pg_trigger, pg_class and to_regclass take no user-table
/// locks, so ordinary startups never block concurrent signal writes.
const INSTALLED_PROBE: &str = "SELECT EXISTS (
                 SELECT 1
                 FROM pg_trigger t
                 JOIN pg_class c ON c.oid = t.tgrelid
                 JOIN pg_namespace n ON n.oid = c.relnamespace
                 WHERE n.nspname = 'public'
                   AND c.relname = 'scarlett_observability_events'
                   AND t.tgname = 'scarlett_signal_changes_audit'
                   AND t.tgenabled = 'O'
                   AND NOT t.tgisinternal
             )
             , to_regclass('public.scarlett_signal_changes_schema') IS NOT NULL
             , to_regclass('public.scarlett_signal_changes') IS NOT NULL";

/// Install the transactional signal-change feed on a reconciled local schema.
/// Call after the base scarlett_observability_events table exists.
pub(super) async fn install(pool: &PgPool) -> Result<(), sqlx::Error> {
    if installed(pool).await? {
        return Ok(());
    }
    let mut transaction = pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL READ COMMITTED")
        .execute(&mut *transaction)
        .await?;
    sqlx::query("SELECT pg_advisory_xact_lock($1)")
        .bind(SIGNAL_CHANGES_INSTALL_LOCK)
        .execute(&mut *transaction)
        .await?;
    // Re-check inside the lock: a concurrent instance may have installed between
    // the unlocked probe and lock acquisition. When the feed is already present,
    // the transaction rolls back without taking any table lock.
    if installed(&mut *transaction).await? {
        return transaction.rollback().await;
    }
    sqlx::raw_sql("LOCK TABLE public.scarlett_observability_events IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *transaction)
        .await?;
    sqlx::raw_sql(INSTALL_SQL)
        .execute(&mut *transaction)
        .await?;
    transaction.commit().await?;
    Ok(())
}

async fn installed(executor: impl sqlx::PgExecutor<'_>) -> Result<bool, sqlx::Error> {
    let (trigger, ledger, outbox): (bool, bool, bool) =
        sqlx::query_as(INSTALLED_PROBE).fetch_one(executor).await?;
    if ledger && !outbox {
        return Err(sqlx::Error::Protocol("signal outbox missing despite an existing migration ledger; restore the outbox to preserve issued cursors".to_owned()));
    }
    if outbox && !ledger {
        return Err(sqlx::Error::Protocol("signal migration ledger missing despite an existing outbox; restore the ledger to preserve issued cursors".to_owned()));
    }
    Ok(trigger && ledger && outbox)
}
