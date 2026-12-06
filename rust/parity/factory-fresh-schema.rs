#![deny(clippy::unwrap_used, clippy::expect_used)]
//! Create-only DDL for the pinned 90-table public PostgreSQL schema.
//!
//! This module does not seed rows or run upgrade migrations. Fresh-create DDL is embedded in
//! `whole-schema-*.sql`; all statements are executed independently, in dependency order.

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
    Created,
    AlreadyPresent,
    Completed { missing: usize },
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

    let outcome = if expected.is_empty() || missing.len() == expected.len() {
        apply(&mut transaction, &statements).await?;
        StartupSchemaOutcome::Created
    } else if missing.is_empty() {
        StartupSchemaOutcome::AlreadyPresent
    } else {
        let missing_count = missing.len();
        apply(&mut transaction, &statements).await?;
        StartupSchemaOutcome::Completed {
            missing: missing_count,
        }
    };
    transaction.commit().await?;
    Ok(outcome)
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

/// Number of independent DDL statements in the pinned composition.
pub const FRESH_SCHEMA_STATEMENT_COUNT: usize = 271;

#[cfg(test)]
#[path = "factory-fresh-schema/tests.rs"]
mod tests;
