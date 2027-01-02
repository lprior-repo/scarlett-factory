//! Moves the tables of a server older than commit 492221dd4 from `agent_api_*` to
//! `scarlett_*`.
//!
//! The caller holds the startup advisory lock and an open transaction. Any error
//! rolls everything back, so a refused upgrade leaves the database as it was.
//! This runs at every start, not once: an older server started after the upgrade
//! creates the old tables again, and rows written to them must not go unnoticed.

use sqlx::PgConnection;
use sqlx::postgres::types::Oid;

use super::StartupSchemaError;

/// Every `agent_api_*` table a released server created, without its prefix.
/// Ledger step `0002-rename-agent-api-tables` checksums this list: do not edit it.
pub(super) const RENAMED_TABLES: [&str; 46] = [
    "agent_versions",
    "agents",
    "ai_spans",
    "background_tasks",
    "channel_config",
    "channel_installations",
    "dataset_items",
    "dataset_run_jobs",
    "dataset_versions",
    "datasets",
    "experiment_results",
    "experiment_scorer_jobs",
    "experiments",
    "favorites",
    "mcp_client_versions",
    "mcp_clients",
    "mcp_server_versions",
    "mcp_servers",
    "memory_run_fences",
    "messages",
    "notifications",
    "observational_memory",
    "prompt_block_versions",
    "prompt_blocks",
    "resources",
    "response_members",
    "responses",
    "schedule_triggers",
    "schedules",
    "scorer_definition_versions",
    "scorer_definitions",
    "scorers",
    "skill_blobs",
    "skill_versions",
    "skills",
    "thread_state",
    "threads",
    "tool_provider_connections",
    "workflow_definitions",
    "workflow_run_entries",
    "workflow_run_owners",
    "workflow_runs",
    "workflow_snapshot",
    "workflow_v1_retired",
    "workspace_versions",
    "workspaces",
];

/// Trigger functions of the renamed tables. Their bodies name those tables.
const RENAMED_FUNCTIONS: [&str; 1] = ["retire_response_membership"];

struct ForeignKey {
    table: Oid,
    name: String,
    definition: String,
}

/// Returns how many tables of the old server were found and dealt with.
pub(super) async fn run(connection: &mut PgConnection) -> Result<usize, StartupSchemaError> {
    let older_data: Vec<(String, bool)> = sqlx::query_as(
        "SELECT suffix, to_regclass('public.scarlett_' || suffix) IS NOT NULL
         FROM unnest($1::text[]) AS suffix
         JOIN pg_class c ON c.oid = to_regclass('public.agent_api_' || suffix)
         WHERE c.relkind IN ('r', 'p')
         ORDER BY suffix",
    )
    .bind(RENAMED_TABLES.as_slice())
    .fetch_all(&mut *connection)
    .await?;
    if older_data.is_empty() {
        return Ok(0);
    }

    let mut moving = Vec::new();
    let mut empty = Vec::new();
    let mut conflicts = Vec::new();
    for (suffix, both_exist) in &older_data {
        let (old, new) = (format!("agent_api_{suffix}"), format!("scarlett_{suffix}"));
        lock(connection, &old).await?;
        if !both_exist {
            moving.push(suffix.as_str());
            continue;
        }
        lock(connection, &new).await?;
        match (
            has_rows(connection, &old).await?,
            has_rows(connection, &new).await?,
        ) {
            (true, true) => conflicts.push(format!("{old} and {new}")),
            (false, true) => empty.push(old),
            (_, false) => {
                empty.push(new);
                moving.push(suffix.as_str());
            }
        }
    }
    if !conflicts.is_empty() {
        return Err(StartupSchemaError::BothTablesPopulated {
            tables: conflicts.join(", "),
        });
    }

    let foreign_keys = detach_foreign_keys(connection, &empty).await?;
    let triggers = trigger_definitions(connection, &empty).await?;
    if !empty.is_empty() {
        // No CASCADE: an unexpected dependent, such as an operator's view, stops the upgrade.
        execute(
            connection,
            &format!("DROP TABLE {}", qualified(&empty).join(", ")),
        )
        .await?;
    }
    for name in RENAMED_FUNCTIONS {
        rename_function(connection, name).await?;
    }
    for suffix in &moving {
        execute(
            connection,
            &format!("ALTER TABLE public.agent_api_{suffix} RENAME TO scarlett_{suffix}"),
        )
        .await?;
    }
    let renamed: Vec<String> = older_data
        .iter()
        .map(|(suffix, _)| format!("public.scarlett_{suffix}"))
        .collect();
    rename_dependents(connection, &renamed).await?;
    for key in foreign_keys {
        let table: String = sqlx::query_scalar("SELECT $1::oid::regclass::text")
            .bind(key.table)
            .fetch_one(&mut *connection)
            .await?;
        execute(
            connection,
            &format!(
                "ALTER TABLE {table} ADD CONSTRAINT {} {}",
                key.name, key.definition
            ),
        )
        .await?;
    }
    for (table, name, definition) in triggers {
        let present: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM pg_trigger
             WHERE tgrelid = ('public.' || $1::text)::regclass AND tgname = $2 AND NOT tgisinternal)",
        )
        .bind(&table)
        .bind(&name)
        .fetch_one(&mut *connection)
        .await?;
        if !present {
            execute(connection, &definition).await?;
        }
    }
    Ok(older_data.len())
}

async fn execute(connection: &mut PgConnection, statement: &str) -> Result<(), sqlx::Error> {
    sqlx::raw_sql(statement).execute(connection).await?;
    Ok(())
}

async fn lock(connection: &mut PgConnection, table: &str) -> Result<(), sqlx::Error> {
    execute(
        connection,
        &format!("LOCK TABLE public.{table} IN ACCESS EXCLUSIVE MODE"),
    )
    .await
}

async fn has_rows(connection: &mut PgConnection, table: &str) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(&format!("SELECT EXISTS (SELECT 1 FROM public.{table})"))
        .fetch_one(connection)
        .await
}

fn qualified(tables: &[String]) -> Vec<String> {
    tables
        .iter()
        .map(|table| format!("public.{table}"))
        .collect()
}

/// Drops the foreign keys that tables outside `targets` hold on them, and returns each one
/// written against the new table name.
async fn detach_foreign_keys(
    connection: &mut PgConnection,
    targets: &[String],
) -> Result<Vec<ForeignKey>, sqlx::Error> {
    let rows: Vec<(Oid, String, String, String)> = sqlx::query_as(
        "SELECT conrelid, conrelid::regclass::text, quote_ident(conname),
                replace(pg_get_constraintdef(oid), 'agent_api_', 'scarlett_')
         FROM pg_constraint
         WHERE contype = 'f' AND conparentid = 0
           AND confrelid = ANY($1::text[]::regclass[]) AND conrelid <> ALL($1::text[]::regclass[])
         ORDER BY 2, 3",
    )
    .bind(qualified(targets))
    .fetch_all(&mut *connection)
    .await?;
    let mut keys = Vec::with_capacity(rows.len());
    for (table, table_name, name, definition) in rows {
        execute(
            connection,
            &format!("ALTER TABLE {table_name} DROP CONSTRAINT {name}"),
        )
        .await?;
        keys.push(ForeignKey {
            table,
            name,
            definition,
        });
    }
    Ok(keys)
}

/// Triggers on the empty new tables. An old table from before a trigger existed must gain it.
async fn trigger_definitions(
    connection: &mut PgConnection,
    tables: &[String],
) -> Result<Vec<(String, String, String)>, sqlx::Error> {
    sqlx::query_as(
        "SELECT c.relname::text, t.tgname::text, pg_get_triggerdef(t.oid)
         FROM pg_trigger t JOIN pg_class c ON c.oid = t.tgrelid
         WHERE t.tgrelid = ANY($1::text[]::regclass[]) AND NOT t.tgisinternal
           AND c.relname LIKE 'scarlett\\_%'
         ORDER BY c.relname, t.tgname",
    )
    .bind(qualified(tables))
    .fetch_all(connection)
    .await
}

async fn rename_function(connection: &mut PgConnection, suffix: &str) -> Result<(), sqlx::Error> {
    let (old, new) = (
        format!("public.agent_api_{suffix}()"),
        format!("public.scarlett_{suffix}()"),
    );
    let (old_exists, new_exists, old_used): (bool, bool, bool) = sqlx::query_as(
        "SELECT to_regprocedure($1) IS NOT NULL, to_regprocedure($2) IS NOT NULL,
                EXISTS (SELECT 1 FROM pg_depend
                        WHERE refclassid = 'pg_proc'::regclass
                          AND refobjid = to_regprocedure($1)::oid)",
    )
    .bind(&old)
    .bind(&new)
    .fetch_one(&mut *connection)
    .await?;
    if !old_exists {
        return Ok(());
    }
    if new_exists {
        // Only one of the two still has a trigger, because one table of each pair is gone.
        let unused = if old_used { &new } else { &old };
        execute(connection, &format!("DROP FUNCTION {unused}")).await?;
        if !old_used {
            return Ok(());
        }
    }
    execute(
        connection,
        &format!("ALTER FUNCTION {old} RENAME TO scarlett_{suffix}"),
    )
    .await?;
    let definition: String = sqlx::query_scalar(
        "SELECT replace(pg_get_functiondef(to_regprocedure($1)), 'agent_api_', 'scarlett_')",
    )
    .bind(&new)
    .fetch_one(&mut *connection)
    .await?;
    execute(connection, &definition).await
}

/// Renames the constraints, indexes, sequences and triggers of `tables`. Constraints go first
/// because renaming one also renames its index.
async fn rename_dependents(
    connection: &mut PgConnection,
    tables: &[String],
) -> Result<(), sqlx::Error> {
    for statements in [
        "SELECT format('ALTER TABLE %s RENAME CONSTRAINT %I TO %I', conrelid::regclass, conname,
                       replace(conname, 'agent_api_', 'scarlett_'))
         FROM pg_constraint
         WHERE conrelid = ANY($1::text[]::regclass[]) AND conparentid = 0
           AND conname LIKE '%agent_api\\_%'",
        "SELECT format('ALTER INDEX %s RENAME TO %I', indexrelid::regclass,
                       replace(c.relname, 'agent_api_', 'scarlett_'))
         FROM pg_index JOIN pg_class c ON c.oid = indexrelid
         WHERE indrelid = ANY($1::text[]::regclass[]) AND c.relname LIKE '%agent_api\\_%'",
        "SELECT format('ALTER SEQUENCE %s RENAME TO %I', c.oid::regclass,
                       replace(c.relname, 'agent_api_', 'scarlett_'))
         FROM pg_depend d JOIN pg_class c ON c.oid = d.objid AND c.relkind = 'S'
         WHERE d.classid = 'pg_class'::regclass AND d.refclassid = 'pg_class'::regclass
           AND d.deptype IN ('a', 'i') AND d.refobjid = ANY($1::text[]::regclass[])
           AND c.relname LIKE '%agent_api\\_%'",
        "SELECT format('ALTER TRIGGER %I ON %s RENAME TO %I', tgname, tgrelid::regclass,
                       replace(tgname, 'agent_api_', 'scarlett_'))
         FROM pg_trigger
         WHERE tgrelid = ANY($1::text[]::regclass[]) AND NOT tgisinternal
           AND tgname LIKE '%agent_api\\_%'",
    ] {
        let statements: Vec<String> = sqlx::query_scalar(statements)
            .bind(tables)
            .fetch_all(&mut *connection)
            .await?;
        for statement in statements {
            execute(connection, &statement).await?;
        }
    }
    Ok(())
}
