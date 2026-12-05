#![deny(clippy::unwrap_used, clippy::expect_used)]
//! Create-only DDL for the pinned 90-table public PostgreSQL schema.
//!
//! This module does not seed rows or run upgrade migrations. Fresh-create DDL is embedded in
//! `whole-schema-*.sql`; all statements are executed independently, in dependency order.

use sqlx::{Connection, PgConnection};

#[path = "factory-fresh-schema/sources.rs"]
mod sources;

/// Number of independent DDL statements in the pinned composition.
pub const FRESH_SCHEMA_STATEMENT_COUNT: usize = 271;

/// Applies the full schema atomically, sending each DDL statement through a separate SQLx query.
pub async fn apply(connection: &mut PgConnection) -> Result<(), sqlx::Error> {
    let mut transaction = connection.begin().await?;
    for statement in sources::statements() {
        sqlx::query(statement).execute(&mut *transaction).await?;
    }
    transaction.commit().await
}

#[cfg(test)]
#[path = "factory-fresh-schema/tests.rs"]
mod tests;
