#![deny(clippy::unwrap_used, clippy::expect_used)]

use sqlx::{Connection, PgConnection, Postgres, Transaction};
use thiserror::Error;

const STARTUP_SCHEMA_LOCK: i64 = 7_214_013_107;
const EXPECTED_TABLES: &str = include_str!("original-tables.txt");
const NATIVE_PRIVATE_SCHEMA: &str = "CREATE TABLE IF NOT EXISTS public.factory_gitlab_authoring_retries (\
    decision_id uuid NOT NULL PRIMARY KEY,\
    org_id text NOT NULL,\
    factory_project_id text NOT NULL,\
    evaluation_id text NOT NULL,\
    work_item_id text NOT NULL,\
    idempotency_key text NOT NULL,\
    decision jsonb NOT NULL,\
    tracking_revision integer NOT NULL,\
    status text NOT NULL CHECK (status IN ('pending','retry','leased','proposed','succeeded','superseded','failed','dismissed')),\
    attempts integer NOT NULL DEFAULT 0,\
    delivery_generation integer NOT NULL DEFAULT 0,\
    failure_occurrence integer NOT NULL DEFAULT 0,\
    available_at timestamptz NOT NULL,\
    lease_owner text,\
    lease_expires_at timestamptz,\
    last_error text,\
    failure_code text,\
    approved_at timestamptz,\
    approved_by text,\
    completed_at timestamptz,\
    created_at timestamptz NOT NULL,\
    updated_at timestamptz NOT NULL,\
    CONSTRAINT factory_gitlab_authoring_retries_decision_fk \
      FOREIGN KEY (decision_id) REFERENCES public.factory_deferred_decisions(id) ON DELETE CASCADE\
)";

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

#[derive(Debug, Eq, PartialEq)]
pub enum AuthoringRetryRollbackState {
    Compatible,
    Blocked,
}

pub async fn authoring_retry_rollback_state(
    pool: &sqlx::PgPool,
) -> Result<AuthoringRetryRollbackState, sqlx::Error> {
    let exists: bool = sqlx::query_scalar(
        "SELECT to_regclass('public.factory_gitlab_authoring_retries') IS NOT NULL",
    )
    .fetch_one(pool)
    .await?;
    if !exists {
        return Ok(AuthoringRetryRollbackState::Compatible);
    }
    let row_security: Option<bool> = sqlx::query_scalar(
        r#"SELECT relrowsecurity OR relforcerowsecurity FROM pg_class
         WHERE oid=to_regclass('public.factory_gitlab_authoring_retries')"#,
    )
    .fetch_optional(pool)
    .await?;
    if row_security != Some(false) {
        return Err(sqlx::Error::Protocol(
            "authoring retry rollback guard cannot verify row security".to_owned(),
        ));
    }
    let blocking: bool = sqlx::query_scalar(
        r#"SELECT EXISTS (SELECT 1 FROM public.factory_gitlab_authoring_retries
         WHERE status NOT IN ('succeeded','superseded','dismissed'))"#,
    )
    .fetch_one(pool)
    .await?;
    Ok(if blocking {
        AuthoringRetryRollbackState::Blocked
    } else {
        AuthoringRetryRollbackState::Compatible
    })
}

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
        StartupSchemaOutcome::Created { altered: 0 }
    } else if missing.is_empty() {
        StartupSchemaOutcome::AlreadyPresent { altered: 0 }
    } else {
        let missing_count = missing.len();
        apply(&mut transaction, &statements).await?;
        StartupSchemaOutcome::Completed {
            missing: missing_count,
            altered: 0,
        }
    };
    sqlx::query(NATIVE_PRIVATE_SCHEMA)
        .execute(&mut *transaction)
        .await?;
    sqlx::query(
        "CREATE INDEX IF NOT EXISTS factory_gitlab_authoring_retries_claim_idx
         ON public.factory_gitlab_authoring_retries (status, available_at, created_at)",
    )
    .execute(&mut *transaction)
    .await?;
    transaction.commit().await?;
    Ok(outcome)
}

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

pub const FRESH_SCHEMA_STATEMENT_COUNT: usize = 271;

#[cfg(test)]
#[path = "factory-fresh-schema/tests.rs"]
pub(crate) mod tests;
