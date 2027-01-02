//! The append-only record of named schema upgrades in `scarlett_schema_upgrades`.
//!
//! To add an upgrade: append a `Step`, do its work in `initialize` between
//! `check` and `record`, and skip that work when `check` returned its name.
//! Additive DDL that an older server can ignore does not need a step. A step
//! makes every older server refuse the database.

use sha2::{Digest, Sha256};
use sqlx::PgConnection;

use super::StartupSchemaError;
use super::rename::RENAMED_TABLES;

struct Step {
    name: &'static str,
    /// What the step does. Its checksum is stored, so never edit a released one.
    definition: &'static [&'static str],
}

/// Also repeated whenever an older server left tables behind. See `initialize`.
pub(super) const STORED_VALUES: &str = "0003-rename-stored-values";
pub(super) const WORKFLOW_CUTOVER: &str = "0004-pin-native-workflows";

const STEPS: [Step; 4] = [
    Step {
        name: "0001-baseline",
        definition: &["additive startup schema of December 2026"],
    },
    Step {
        name: "0002-rename-agent-api-tables",
        definition: &RENAMED_TABLES,
    },
    Step {
        name: STORED_VALUES,
        definition: &["agent_api keys and values stored inside rows become scarlett"],
    },
    Step {
        name: WORKFLOW_CUTOVER,
        definition: &[
            "live native dynamic workflows require scarlett-v1 pins and admission records after start",
        ],
    },
];

impl Step {
    fn checksum(&self) -> String {
        format!("{:x}", Sha256::digest(self.definition.join("\n")))
    }
}

/// Returns the names already recorded. Fails, before anything is changed, when
/// this server must not touch the database.
pub(super) async fn check(
    connection: &mut PgConnection,
) -> Result<Vec<String>, StartupSchemaError> {
    if !installed(connection).await? {
        return Ok(Vec::new());
    }
    let rows: Vec<(String, String, String)> = sqlx::query_as(
        "SELECT name, checksum, server_version FROM public.scarlett_schema_upgrades ORDER BY sequence",
    )
    .fetch_all(&mut *connection)
    .await?;
    let mut applied = Vec::with_capacity(rows.len());
    for (name, checksum, server_version) in rows {
        let Some(step) = STEPS.iter().find(|step| step.name == name) else {
            return Err(StartupSchemaError::NewerDatabase {
                step: name,
                server_version,
            });
        };
        if step.checksum() != checksum {
            return Err(StartupSchemaError::ChangedUpgrade {
                step: name,
                server_version,
            });
        }
        applied.push(name);
    }
    Ok(applied)
}

pub(super) async fn record(
    connection: &mut PgConnection,
    applied: &[String],
) -> Result<(), sqlx::Error> {
    if !installed(connection).await? {
        sqlx::raw_sql(include_str!(
            "../../../../../../migrations/scarlett-schema-upgrades.sql"
        ))
        .execute(&mut *connection)
        .await?;
    }
    for step in &STEPS {
        if applied.iter().any(|name| name == step.name) {
            continue;
        }
        sqlx::query(
            "INSERT INTO public.scarlett_schema_upgrades (name, checksum, server_version)
             VALUES ($1, $2, $3)",
        )
        .bind(step.name)
        .bind(step.checksum())
        .bind(env!("CARGO_PKG_VERSION"))
        .execute(&mut *connection)
        .await?;
    }
    Ok(())
}

async fn installed(connection: &mut PgConnection) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar("SELECT to_regclass('public.scarlett_schema_upgrades') IS NOT NULL")
        .fetch_one(connection)
        .await
}
