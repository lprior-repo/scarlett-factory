#![deny(clippy::unwrap_used, clippy::expect_used)]
//! Create-only DDL for the pinned 90-table public PostgreSQL schema.
//!
//! This module does not seed rows or run upgrade migrations. Fresh-create DDL is embedded in
//! `whole-schema-*.sql`; all statements are executed independently, in dependency order.
//!
//! After creating missing tables, the reconciler upgrades every existing `mastra_*`
//! table to the pinned column set: missing columns are added, legacy extra NOT NULL
//! columns are relaxed, and integer columns are widened to bigint when expected.
//! Non-mastra tables are not reconciled.

use sqlx::{Connection, PgConnection, Postgres, Transaction};
use thiserror::Error;

const STARTUP_SCHEMA_LOCK: i64 = 7_214_013_107;
const EXPECTED_TABLES: &str = include_str!("original-tables.txt");

#[derive(Debug, Error)]
pub enum StartupSchemaError {
    #[error("failed to inspect or initialize the public schema: {0}")]
    Database(#[from] sqlx::Error),
    #[error("fresh schema composition has {actual} DDL statements; expected {expected}")]
    InvalidComposition { actual: usize, expected: usize },
}

#[derive(Debug, Eq, PartialEq)]
pub enum StartupSchemaOutcome {
    Created { altered: usize },
    AlreadyPresent { altered: usize },
    Completed { missing: usize, altered: usize },
}

/// Creates missing tables, indexes, and constraints idempotently on a partial
/// or empty public schema, matching the original `@mastra/pg` behavior.
/// The transaction advisory lock serializes concurrent first boots.
pub async fn ensure_public_schema(
    connection: &mut PgConnection,
) -> Result<StartupSchemaOutcome, StartupSchemaError> {
    let mut transaction = connection.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock($1)")
        .bind(STARTUP_SCHEMA_LOCK)
        .execute(&mut *transaction)
        .await?;

    let existing: Vec<String> =
        sqlx::query_scalar("SELECT tablename FROM pg_tables WHERE schemaname = 'public'")
            .fetch_all(&mut *transaction)
            .await?;
    let expected: Vec<&str> = EXPECTED_TABLES
        .lines()
        .map(str::trim)
        .filter(|table| !table.is_empty())
        .collect();
    let missing: Vec<&str> = expected
        .iter()
        .copied()
        .filter(|table| !existing.iter().any(|name| name == table))
        .collect();

    let statements = sources::statements();
    if statements.len() != FRESH_SCHEMA_STATEMENT_COUNT {
        return Err(StartupSchemaError::InvalidComposition {
            actual: statements.len(),
            expected: FRESH_SCHEMA_STATEMENT_COUNT,
        });
    }

    // Create any missing tables idempotently first.
    if expected.is_empty() || missing.len() == expected.len() {
        apply(&mut transaction, &statements).await?;
        transaction.commit().await?;
        Ok(StartupSchemaOutcome::Created { altered: 0 })
    } else if missing.is_empty() {
        transaction.commit().await?;
        Ok(StartupSchemaOutcome::AlreadyPresent { altered: 0 })
    } else {
        let missing_count = missing.len();
        apply(&mut transaction, &statements).await?;
        transaction.commit().await?;
        Ok(StartupSchemaOutcome::Completed {
            missing: missing_count,
            altered: 0,
        })
    }
}

/// Reconciles existing mastra tables to the expected column set.
pub async fn reconcile_mastra_tables(pool: &sqlx::PgPool) -> Result<usize, sqlx::Error> {
    let schemas = mastra_schemas::all_mastra_schemas();
    let mut altered = 0;
    for schema in schemas {
        let before = table_shape(pool, schema.name).await?;
        pg_collection::ensure_collection(pool, &schema).await?;
        let after = table_shape(pool, schema.name).await?;
        if before != after {
            altered += 1;
        }
    }
    Ok(altered)
}

/// Catalog shape of `table`: every column with type and nullability, plus its indexes, so
/// nullability, type, and index repairs all count as changes.
async fn table_shape(pool: &sqlx::PgPool, table: &str) -> Result<Vec<String>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT shape FROM (
             SELECT 'c:' || column_name || ':' || data_type || ':' || is_nullable AS shape FROM information_schema.columns WHERE table_schema = current_schema() AND table_name = $1
             UNION ALL
             SELECT 'i:' || indexdef FROM pg_indexes WHERE schemaname = current_schema() AND tablename = $1
         ) shapes ORDER BY shape",
    )
    .bind(table)
    .fetch_all(pool)
    .await
}

/// Executes all fresh-schema DDL inside the caller's transaction.
async fn apply(
    transaction: &mut Transaction<'_, Postgres>,
    statements: &[&str],
) -> Result<(), sqlx::Error> {
    for statement in statements {
        sqlx::query(statement).execute(&mut **transaction).await?;
    }
    Ok(())
}

#[path = "factory-fresh-schema/sources.rs"]
mod sources;

use crate::{mastra_schemas, units::factory_pg_collection as pg_collection};

/// Number of independent DDL statements in the pinned composition.
pub const FRESH_SCHEMA_STATEMENT_COUNT: usize = 271;

#[cfg(test)]
#[path = "factory-fresh-schema/tests.rs"]
pub(crate) mod tests;
