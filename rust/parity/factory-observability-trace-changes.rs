//! Versioned outbox install for the root-change audit trail on public.mastra_ai_spans.
//!
//! The first install runs as one transaction: a dedicated advisory lock serializes
//! concurrent instances, ACCESS EXCLUSIVE on mastra_ai_spans blocks concurrent span
//! writes while the migration SQL installs the outbox table, indexes, trigger
//! function, and the deterministic one-time root backfill. Ordinary startups take a
//! catalog-only probe and never touch writer locks.
#![deny(clippy::unwrap_used, clippy::expect_used)]

use sqlx::PgPool;

/// Dedicated advisory lock serializing span-changes installs across instances.
/// Distinct from fresh_schema's startup lock so the two never nest in reverse order;
/// overlapping fresh_schema DDL and this install serialize on the table lock instead.
const SPAN_CHANGES_INSTALL_LOCK: i64 = 7_214_013_108;

const INSTALL_SQL: &str = include_str!("factory-observability-trace-changes.sql");

/// Install the transactional trace feed on a reconciled local schema.
pub(crate) async fn install(pool: &PgPool) -> Result<(), sqlx::Error> {
    if installed(pool).await? {
        return Ok(());
    }
    let mut transaction = pool.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock($1)")
        .bind(SPAN_CHANGES_INSTALL_LOCK)
        .execute(&mut *transaction)
        .await?;
    sqlx::raw_sql("LOCK TABLE public.mastra_ai_spans IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *transaction)
        .await?;
    sqlx::raw_sql(INSTALL_SQL)
        .execute(&mut *transaction)
        .await?;
    transaction.commit().await?;
    Ok(())
}

/// Catalog-only probe: pg_trigger, pg_class and to_regclass take no user-table
/// locks, so ordinary startups never block concurrent span writes.
async fn installed(pool: &PgPool) -> Result<bool, sqlx::Error> {
    let present: bool = sqlx::query_scalar(
        "SELECT EXISTS (
                 SELECT 1
                 FROM pg_trigger t
                 JOIN pg_class c ON c.oid = t.tgrelid
                 JOIN pg_namespace n ON n.oid = c.relnamespace
                 WHERE n.nspname = 'public'
                   AND c.relname = 'mastra_ai_spans'
                   AND t.tgname = 'scarlett_span_changes_root_audit'
                   AND t.tgenabled = 'O'
                   AND NOT t.tgisinternal
             )
             AND to_regclass('public.scarlett_span_changes') IS NOT NULL
             AND to_regclass('public.scarlett_span_changes_schema') IS NOT NULL",
    )
    .fetch_one(pool)
    .await?;
    Ok(present)
}
