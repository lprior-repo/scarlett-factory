//! Native port of `IntakeStorage.init()` (`@mastra/factory` storage/domains/intake/base.js),
//! the work the original's `intake.ensureReady()` does before an intake read.
//!
//! Order, as the original runs it:
//! 1. `ensureCollections` for `intake_org_settings`, `intake_source_subscriptions`, and
//!    `intake_data_migrations` (`PgFactoryStorage` DDL, `@mastra/pg` `#ensureCollection`).
//! 2. For each legacy table that exists (`ensureLegacyCollections`), the same DDL over the
//!    legacy schema. A database without the table never gets it.
//! 3. Fold legacy `intake_settings` into `intake_org_settings` for each org without a row
//!    (`mergeIntakeSelections`).
//! 4. Copy legacy `intake_source_bindings` into `intake_source_subscriptions` once, in a
//!    serializable transaction that also writes the marker row.
//!
//! The original caches a successful `ensureReady` per FactoryStorage instance, so this does too,
//! keyed by database: each database initializes once per process. A failure is returned to the
//! caller and not cached, so the next request runs the work again.

use std::collections::BTreeMap;
use std::future::Future;
use std::sync::{Arc, Mutex, PoisonError};

use serde_json::{Map, Value, json};
use sqlx::PgPool;
use sqlx::postgres::PgConnectOptions;
use tokio::sync::OnceCell;

const COPY_LEGACY_BINDINGS_MIGRATION: &str = "copy_intake_source_bindings_to_subscriptions";
/// `@mastra/pg` retries a serializable transaction that fails with 40001 up to this many attempts.
const SERIALIZABLE_ATTEMPTS: u32 = 3;

#[derive(Clone, Copy)]
enum ColumnType {
    UuidPk,
    Text,
    Json,
    Timestamp,
}

impl ColumnType {
    const fn sql(self) -> &'static str {
        match self {
            Self::UuidPk => "UUID",
            Self::Text => "TEXT",
            Self::Json => "JSONB",
            Self::Timestamp => "TIMESTAMPTZ",
        }
    }
}

struct Column {
    name: &'static str,
    kind: ColumnType,
    nullable: bool,
    primary_key: bool,
}

impl Column {
    const fn is_primary_key(&self) -> bool {
        matches!(self.kind, ColumnType::UuidPk) || self.primary_key
    }

    fn ddl(&self) -> String {
        let mut ddl = format!("\"{}\" {}", self.name, self.kind.sql());
        if self.is_primary_key() {
            ddl.push_str(" PRIMARY KEY");
        } else if !self.nullable {
            ddl.push_str(" NOT NULL");
        }
        ddl
    }
}

struct Index {
    name: &'static str,
    columns: &'static [&'static str],
}

struct Collection {
    name: &'static str,
    columns: &'static [Column],
    unique: &'static [Index],
    indexes: &'static [Index],
}

const fn column(name: &'static str, kind: ColumnType) -> Column {
    Column {
        name,
        kind,
        nullable: false,
        primary_key: false,
    }
}

const fn nullable(name: &'static str, kind: ColumnType) -> Column {
    Column {
        name,
        kind,
        nullable: true,
        primary_key: false,
    }
}

const ORG_SETTINGS: Collection = Collection {
    name: "intake_org_settings",
    columns: &[
        column("id", ColumnType::UuidPk),
        column("org_id", ColumnType::Text),
        column("config", ColumnType::Json),
        column("created_at", ColumnType::Timestamp),
        column("updated_at", ColumnType::Timestamp),
    ],
    unique: &[Index {
        name: "intake_org_settings_org_unique",
        columns: &["org_id"],
    }],
    indexes: &[],
};

const SUBSCRIPTIONS: Collection = Collection {
    name: "intake_source_subscriptions",
    columns: &[
        column("id", ColumnType::UuidPk),
        column("org_id", ColumnType::Text),
        column("integration_id", ColumnType::Text),
        column("source_id", ColumnType::Text),
        column("factory_project_id", ColumnType::Text),
        nullable("labels", ColumnType::Json),
        nullable("created_by_user_id", ColumnType::Text),
        column("created_at", ColumnType::Timestamp),
        column("updated_at", ColumnType::Timestamp),
    ],
    unique: &[Index {
        name: "intake_source_subscriptions_org_integration_source_project_unique",
        columns: &[
            "org_id",
            "integration_id",
            "source_id",
            "factory_project_id",
        ],
    }],
    indexes: &[Index {
        name: "intake_source_subscriptions_project_idx",
        columns: &["org_id", "factory_project_id"],
    }],
};

const DATA_MIGRATIONS: Collection = Collection {
    name: "intake_data_migrations",
    columns: &[
        Column {
            name: "name",
            kind: ColumnType::Text,
            nullable: false,
            primary_key: true,
        },
        column("completed_at", ColumnType::Timestamp),
    ],
    unique: &[],
    indexes: &[],
};

const LEGACY_SETTINGS: Collection = Collection {
    name: "intake_settings",
    columns: &[
        column("id", ColumnType::UuidPk),
        column("org_id", ColumnType::Text),
        column("user_id", ColumnType::Text),
        column("config", ColumnType::Json),
        column("created_at", ColumnType::Timestamp),
        column("updated_at", ColumnType::Timestamp),
    ],
    unique: &[Index {
        name: "intake_settings_org_user_unique",
        columns: &["org_id", "user_id"],
    }],
    indexes: &[],
};

const LEGACY_BINDINGS: Collection = Collection {
    name: "intake_source_bindings",
    columns: &[
        column("id", ColumnType::UuidPk),
        column("org_id", ColumnType::Text),
        column("integration_id", ColumnType::Text),
        column("source_id", ColumnType::Text),
        column("factory_project_id", ColumnType::Text),
        nullable("created_by_user_id", ColumnType::Text),
        column("created_at", ColumnType::Timestamp),
        column("updated_at", ColumnType::Timestamp),
    ],
    unique: &[Index {
        name: "intake_source_bindings_org_integration_source_unique",
        columns: &["org_id", "integration_id", "source_id"],
    }],
    indexes: &[Index {
        name: "intake_source_bindings_project_idx",
        columns: &["org_id", "factory_project_id"],
    }],
};

const COPY_BINDINGS_SQL: &str = "\
INSERT INTO intake_source_subscriptions \
  (id, org_id, integration_id, source_id, factory_project_id, labels, created_by_user_id, created_at, updated_at) \
SELECT gen_random_uuid(), b.org_id, b.integration_id, b.source_id, b.factory_project_id, \
  NULL::jsonb, b.created_by_user_id, b.created_at, b.updated_at \
FROM intake_source_bindings b \
WHERE NOT EXISTS ( \
  SELECT 1 FROM intake_source_subscriptions s \
  WHERE s.org_id = b.org_id AND s.integration_id = b.integration_id \
    AND s.source_id = b.source_id AND s.factory_project_id = b.factory_project_id)";

/// `ensureReady` results, one cell per database. The original caches per FactoryStorage instance,
/// so a process that talks to two databases initializes each of them.
static READY: Mutex<BTreeMap<String, Arc<OnceCell<()>>>> = Mutex::new(BTreeMap::new());

/// Run the intake domain's `init()` once per database per process. Callers run this before any
/// intake read that the original would have preceded with `intake.ensureReady()`.
pub(super) async fn ensure_intake_ready(pool: &PgPool) -> Result<(), sqlx::Error> {
    initialize_once(&READY, database_key(&pool.connect_options()), || init(pool)).await
}

/// Run `run` for `key` unless it already succeeded for that key. Concurrent callers for one key
/// wait on the same cell, and a failure leaves the cell empty for the next caller.
async fn initialize_once<F, Fut>(
    registry: &Mutex<BTreeMap<String, Arc<OnceCell<()>>>>,
    key: String,
    run: F,
) -> Result<(), sqlx::Error>
where
    F: FnOnce() -> Fut,
    Fut: Future<Output = Result<(), sqlx::Error>>,
{
    let cell = {
        let mut cells = registry.lock().unwrap_or_else(PoisonError::into_inner);
        Arc::clone(cells.entry(key).or_default())
    };
    cell.get_or_try_init(run).await?;
    Ok(())
}

/// Identifies the endpoint a pool connects to: role, host, port, Unix socket path, and database.
/// Endpoints that differ in any of these are separate databases for readiness.
fn database_key(options: &PgConnectOptions) -> String {
    let socket = options.get_socket().map(|path| path.display().to_string());
    format!(
        "{}@{}:{}/{}?socket={}",
        options.get_username(),
        options.get_host(),
        options.get_port(),
        options.get_database().unwrap_or_default(),
        socket.unwrap_or_default()
    )
}

async fn init(pool: &PgPool) -> Result<(), sqlx::Error> {
    for collection in [&ORG_SETTINGS, &SUBSCRIPTIONS, &DATA_MIGRATIONS] {
        ensure_collection(pool, collection).await?;
    }
    let has_legacy_settings = ensure_legacy_collection(pool, &LEGACY_SETTINGS).await?;
    let has_legacy_bindings = ensure_legacy_collection(pool, &LEGACY_BINDINGS).await?;
    if has_legacy_settings {
        fold_legacy_selections(pool).await?;
    }
    if has_legacy_bindings {
        copy_legacy_bindings(pool).await?;
    }
    Ok(())
}

async fn ensure_legacy_collection(
    pool: &PgPool,
    collection: &Collection,
) -> Result<bool, sqlx::Error> {
    let exists: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM information_schema.tables \
         WHERE table_schema = current_schema() AND table_name = $1)",
    )
    .bind(collection.name)
    .fetch_one(pool)
    .await?;
    if exists {
        ensure_collection(pool, collection).await?;
    }
    Ok(exists)
}

/// `PgFactoryStorage.#ensureCollection`: additive and idempotent, so it is safe on every boot.
async fn ensure_collection(pool: &PgPool, collection: &Collection) -> Result<(), sqlx::Error> {
    let table = collection.name;
    let defs: Vec<String> = collection.columns.iter().map(Column::ddl).collect();
    execute(
        pool,
        &format!(
            "CREATE TABLE IF NOT EXISTS \"{table}\" ({})",
            defs.join(", ")
        ),
    )
    .await?;
    for def in &defs {
        execute(
            pool,
            &format!("ALTER TABLE \"{table}\" ADD COLUMN IF NOT EXISTS {def}"),
        )
        .await?;
    }
    for column in collection
        .columns
        .iter()
        .filter(|column| column.nullable && !column.is_primary_key())
    {
        drop_not_null(pool, table, column.name).await?;
    }
    let required: Vec<String> = sqlx::query_scalar(REQUIRED_COLUMNS_SQL)
        .bind(table)
        .fetch_all(pool)
        .await?;
    for name in required.iter().filter(|name| {
        !collection
            .columns
            .iter()
            .any(|column| column.name == name.as_str())
            && is_identifier(name)
    }) {
        drop_not_null(pool, table, name).await?;
    }
    for index in collection.unique {
        create_index(pool, "CREATE UNIQUE INDEX", table, index).await?;
    }
    for index in collection.indexes {
        create_index(pool, "CREATE INDEX", table, index).await?;
    }
    Ok(())
}

/// Columns that are NOT NULL and not part of the primary key, as `@mastra/pg` finds them.
const REQUIRED_COLUMNS_SQL: &str = "\
SELECT c.column_name FROM information_schema.columns c \
WHERE c.table_schema = current_schema() AND c.table_name = $1 AND c.is_nullable = 'NO' \
  AND NOT EXISTS ( \
    SELECT 1 FROM information_schema.table_constraints tc \
    JOIN information_schema.key_column_usage k \
      ON k.constraint_schema = tc.constraint_schema AND k.constraint_name = tc.constraint_name \
    WHERE tc.table_schema = c.table_schema AND tc.table_name = c.table_name \
      AND tc.constraint_type = 'PRIMARY KEY' AND k.column_name = c.column_name)";

async fn drop_not_null(pool: &PgPool, table: &str, column: &str) -> Result<(), sqlx::Error> {
    execute(
        pool,
        &format!("ALTER TABLE \"{table}\" ALTER COLUMN \"{column}\" DROP NOT NULL"),
    )
    .await
}

async fn create_index(
    pool: &PgPool,
    statement: &str,
    table: &str,
    index: &Index,
) -> Result<(), sqlx::Error> {
    let columns = index
        .columns
        .iter()
        .map(|column| format!("\"{column}\""))
        .collect::<Vec<_>>()
        .join(", ");
    execute(
        pool,
        &format!(
            "{statement} IF NOT EXISTS \"{}\" ON \"{table}\" ({columns})",
            index.name
        ),
    )
    .await
}

async fn execute(pool: &PgPool, sql: &str) -> Result<(), sqlx::Error> {
    sqlx::query(sql).execute(pool).await.map(|_| ())
}

/// `mergeIntakeSelections`: an integration is enabled if any member enabled it, and its source
/// ids are the ordered union of every enabled member's sources, or null when there are none.
fn merge_selections(configs: &[Value]) -> Result<Map<String, Value>, sqlx::Error> {
    let mut merged: BTreeMap<&str, (bool, Vec<&str>)> = BTreeMap::new();
    for config in configs {
        let selections = config
            .as_object()
            .ok_or_else(|| unsupported("intake_settings.config is not an object"))?;
        for (integration_id, selection) in selections {
            let enabled = selection_enabled(selection)?;
            let (current_enabled, source_ids) = merged
                .entry(integration_id.as_str())
                .or_insert((false, Vec::new()));
            *current_enabled |= enabled;
            if enabled {
                for source_id in selection_source_ids(selection)? {
                    if !source_ids.contains(&source_id) {
                        source_ids.push(source_id);
                    }
                }
            }
        }
    }
    Ok(merged
        .into_iter()
        .map(|(integration_id, (enabled, source_ids))| {
            let source_ids = if source_ids.is_empty() {
                Value::Null
            } else {
                json!(source_ids)
            };
            (
                integration_id.to_owned(),
                json!({"enabled": enabled, "sourceIds": source_ids}),
            )
        })
        .collect())
}

pub(super) fn selection_source_ids(selection: &Value) -> Result<Vec<&str>, sqlx::Error> {
    match selection.get("sourceIds") {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(Value::Array(items)) => items
            .iter()
            .map(|item| {
                item.as_str()
                    .ok_or_else(|| unsupported("intake sourceIds has a non-string entry"))
            })
            .collect(),
        Some(_) => Err(unsupported("intake sourceIds is not an array")),
    }
}

async fn fold_legacy_selections(pool: &PgPool) -> Result<(), sqlx::Error> {
    let rows: Vec<(String, Value)> = sqlx::query_as("SELECT org_id, config FROM intake_settings")
        .fetch_all(pool)
        .await?;
    let mut by_org: BTreeMap<String, Vec<Value>> = BTreeMap::new();
    for (org_id, config) in rows {
        by_org.entry(org_id).or_default().push(config);
    }
    for (org_id, configs) in by_org {
        let merged = merge_selections(&configs)?;
        sqlx::query(
            "INSERT INTO intake_org_settings (id, org_id, config, created_at, updated_at) \
             VALUES (gen_random_uuid(), $1, $2, now(), now()) \
             ON CONFLICT (org_id) DO NOTHING",
        )
        .bind(org_id)
        .bind(Value::Object(merged))
        .execute(pool)
        .await?;
    }
    Ok(())
}

/// `#copyLegacyBindings`: a unique violation is swallowed, as the original does. The transaction
/// rolls back, so the marker stays unwritten and the next start retries.
async fn copy_legacy_bindings(pool: &PgPool) -> Result<(), sqlx::Error> {
    run_serializable(|| copy_legacy_bindings_once(pool)).await
}

/// Retry `run` while it fails with a serialization conflict (`SERIALIZABLE_ATTEMPTS` in all), and
/// treat a unique violation as done: the transaction rolled back, and the next start retries.
pub(super) async fn run_serializable<F, Fut>(run: F) -> Result<(), sqlx::Error>
where
    F: Fn() -> Fut,
    Fut: Future<Output = Result<(), sqlx::Error>>,
{
    let mut attempt = 1;
    loop {
        match run().await {
            Err(error) if attempt < SERIALIZABLE_ATTEMPTS && has_sqlstate(&error, "40001") => {
                attempt += 1;
            }
            Err(error) if has_sqlstate(&error, "23505") => return Ok(()),
            result => return result,
        }
    }
}

/// `enabled` of one integration's selection. The original reads it as a truthy value; both shapes
/// Factory writes are booleans.
pub(super) fn selection_enabled(selection: &Value) -> Result<bool, sqlx::Error> {
    selection
        .get("enabled")
        .and_then(Value::as_bool)
        .ok_or_else(|| unsupported("intake selection enabled is not a boolean"))
}

async fn copy_legacy_bindings_once(pool: &PgPool) -> Result<(), sqlx::Error> {
    let mut tx = pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL SERIALIZABLE")
        .execute(&mut *tx)
        .await?;
    let done: bool =
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM intake_data_migrations WHERE name = $1)")
            .bind(COPY_LEGACY_BINDINGS_MIGRATION)
            .fetch_one(&mut *tx)
            .await?;
    if !done {
        sqlx::query(COPY_BINDINGS_SQL).execute(&mut *tx).await?;
        sqlx::query("INSERT INTO intake_data_migrations (name, completed_at) VALUES ($1, now())")
            .bind(COPY_LEGACY_BINDINGS_MIGRATION)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await
}

fn has_sqlstate(error: &sqlx::Error, expected: &str) -> bool {
    error
        .as_database_error()
        .and_then(|database| database.code())
        .is_some_and(|code| code == expected)
}

/// `^[A-Za-z_][A-Za-z0-9_]*$`, the identifier rule `@mastra/pg` applies to names it reads back.
fn is_identifier(name: &str) -> bool {
    let mut chars = name.chars();
    chars
        .next()
        .is_some_and(|first| first.is_ascii_alphabetic() || first == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

pub(super) fn unsupported(detail: &str) -> sqlx::Error {
    sqlx::Error::Protocol(format!("unsupported legacy intake data: {detail}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use sqlx::postgres::PgPoolOptions;
    use std::sync::atomic::{AtomicUsize, Ordering};
    #[test]
    fn merge_unions_enabled_sources_in_order() -> Result<(), sqlx::Error> {
        let configs = [
            json!({"linear": {"enabled": true, "sourceIds": ["a", "b"]}}),
            json!({"linear": {"enabled": false, "sourceIds": ["c"]}, "github": {"enabled": false, "sourceIds": null}}),
            json!({"linear": {"enabled": true, "sourceIds": ["b", "d"]}}),
        ];
        let merged = merge_selections(&configs)?;
        assert_eq!(
            Value::Object(merged),
            json!({
                "linear": {"enabled": true, "sourceIds": ["a", "b", "d"]},
                "github": {"enabled": false, "sourceIds": null}
            })
        );
        Ok(())
    }

    #[tokio::test]
    async fn initialize_once_runs_each_database_key_once() -> Result<(), sqlx::Error> {
        let registry = Mutex::new(BTreeMap::new());
        let runs = AtomicUsize::new(0);
        for key in ["first", "second", "first"] {
            initialize_once(&registry, key.to_owned(), || async {
                runs.fetch_add(1, Ordering::SeqCst);
                Ok(())
            })
            .await?;
        }
        assert_eq!(runs.load(Ordering::SeqCst), 2);
        Ok(())
    }

    #[tokio::test]
    async fn failed_initialization_is_retried_for_the_same_database() -> Result<(), sqlx::Error> {
        let registry = Mutex::new(BTreeMap::new());
        let attempts = AtomicUsize::new(0);
        let failed = initialize_once(&registry, "db".to_owned(), || async {
            attempts.fetch_add(1, Ordering::SeqCst);
            Err(unsupported("interrupted"))
        })
        .await;
        assert!(failed.is_err());
        initialize_once(&registry, "db".to_owned(), || async {
            attempts.fetch_add(1, Ordering::SeqCst);
            Ok(())
        })
        .await?;
        assert_eq!(attempts.load(Ordering::SeqCst), 2);
        Ok(())
    }

    #[tokio::test]
    async fn each_database_has_its_own_readiness_key() -> Result<(), sqlx::Error> {
        let first =
            PgPoolOptions::new().connect_lazy("postgres://scarlett@localhost:5432/first")?;
        let second =
            PgPoolOptions::new().connect_lazy("postgres://scarlett@localhost:5432/second")?;
        assert_ne!(
            database_key(&first.connect_options()),
            database_key(&second.connect_options())
        );
        Ok(())
    }

    #[test]
    fn readiness_key_separates_unix_socket_endpoints() {
        let first = PgConnectOptions::new()
            .socket("/run/postgresql-a")
            .database("app");
        let second = PgConnectOptions::new()
            .socket("/run/postgresql-b")
            .database("app");
        assert_ne!(database_key(&first), database_key(&second));
    }
}
