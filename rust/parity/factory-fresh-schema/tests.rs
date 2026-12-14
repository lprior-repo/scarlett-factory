use std::error::Error;

use sqlx::postgres::PgConnectOptions;
use sqlx::{Connection, PgConnection, PgPool};
use std::str::FromStr;

use super::{FRESH_SCHEMA_STATEMENT_COUNT, StartupSchemaOutcome, ensure_public_schema, sources};
use crate::units::factory_pg_collection::{
    CollectionSchema, Column, ColumnType, ensure_collection,
};

pub(crate) struct Lab {
    pub(crate) pool: PgPool,
    admin: PgConnection,
    name: String,
}

impl Lab {
    pub(crate) async fn open(tag: &str) -> Result<Option<Self>, Box<dyn Error>> {
        let lab = Self::empty(tag).await?;
        if let Some(lab) = &lab {
            ensure_public_schema(&mut *lab.pool.acquire().await?).await?;
        }
        Ok(lab)
    }

    pub(crate) async fn from_dump(tag: &str, sql: &str) -> Result<Option<Self>, Box<dyn Error>> {
        let lab = Self::empty(tag).await?;
        if let Some(lab) = &lab {
            let mut connection = lab.pool.acquire().await?;
            sqlx::raw_sql(sql).execute(&mut *connection).await?;
            connection.close().await?;
        }
        Ok(lab)
    }

    pub(crate) async fn empty(tag: &str) -> Result<Option<Self>, Box<dyn Error>> {
        let Ok(database_url) = std::env::var("DATABASE_URL") else {
            eprintln!(
                "ignored: DATABASE_URL is absent; set it to a fresh disposable PostgreSQL database"
            );
            return Ok(None);
        };
        if std::env::var("SCARLETT_PARITY_DISPOSABLE_DB").as_deref() != Ok("yes") {
            eprintln!(
                "ignored: set SCARLETT_PARITY_DISPOSABLE_DB=yes to opt in to the disposable database test"
            );
            return Ok(None);
        }
        let (admin, options, name) = scratch_database(&database_url, tag).await?;
        let pool = PgPool::connect_with(options).await?;
        Ok(Some(Self { pool, admin, name }))
    }

    pub(crate) async fn finish(self) -> Result<(), Box<dyn Error>> {
        let name = self.name;
        let mut admin = self.admin;
        self.pool.close().await;
        sqlx::query(&format!("DROP DATABASE {name} WITH (FORCE)"))
            .execute(&mut admin)
            .await?;
        Ok(())
    }
}

pub(crate) async fn scratch_database(
    database_url: &str,
    tag: &str,
) -> Result<(PgConnection, PgConnectOptions, String), Box<dyn Error>> {
    let mut admin = PgConnection::connect(database_url).await?;
    let name = format!("scarlett_{tag}_{}", std::process::id());
    sqlx::query(&format!("DROP DATABASE IF EXISTS {name}"))
        .execute(&mut admin)
        .await?;
    sqlx::query(&format!("CREATE DATABASE {name}"))
        .execute(&mut admin)
        .await?;
    let options = PgConnectOptions::from_str(database_url)?.database(&name);
    Ok((admin, options, name))
}
#[test]
fn statement_count_and_tables_match_the_pinned_manifest() {
    let statements = sources::statements();
    assert_eq!(statements.len(), FRESH_SCHEMA_STATEMENT_COUNT);

    let mut actual = sources::created_tables();
    let mut expected: Vec<String> = include_str!("../original-tables.txt")
        .lines()
        .map(str::trim)
        .filter(|table| !table.is_empty())
        .map(str::to_owned)
        .collect();
    actual.sort();
    expected.sort();

    assert_eq!(expected.len(), 90);
    assert_eq!(actual.len(), expected.len());
    assert_eq!(actual, expected);
}

#[tokio::test]
async fn upgrades_a_complete_legacy_schema_without_changing_existing_decisions()
-> Result<(), Box<dyn Error>> {
    let database = replay_db_rs::ReplayDb::start(replay_db_rs::ToolPaths::from_path()?).await?;
    let pool = PgPool::connect(&database.url()).await?;
    assert_eq!(
        super::authoring_retry_rollback_state(&pool).await?,
        super::AuthoringRetryRollbackState::Compatible
    );
    for statement in sources::statements() {
        sqlx::query(statement).execute(&pool).await?;
    }
    let decision_id = "7e000000-0000-4000-8000-000000000101";
    sqlx::query(
        "INSERT INTO factory_deferred_decisions \
         (id,org_id,factory_project_id,evaluation_id,idempotency_key,causal_chain,decision,status,attempts,available_at,created_at,updated_at) \
         VALUES ($1::uuid,'local','project','legacy-eval','legacy-row','[]','{}','succeeded',1,now(),now(),now())",
    )
    .bind(decision_id)
    .execute(&pool)
    .await?;
    assert!(
        !sqlx::query_scalar::<_, bool>(
            "SELECT to_regclass('public.factory_gitlab_authoring_retries') IS NOT NULL",
        )
        .fetch_one(&pool)
        .await?
    );
    let mut connection = pool.acquire().await?;
    assert_eq!(
        ensure_public_schema(&mut connection).await?,
        StartupSchemaOutcome::AlreadyPresent { altered: 0 }
    );
    let legacy_status: String =
        sqlx::query_scalar("SELECT status FROM factory_deferred_decisions WHERE id=$1::uuid")
            .bind(decision_id)
            .fetch_one(&mut *connection)
            .await?;
    assert_eq!(legacy_status, "succeeded");
    assert!(
        sqlx::query_scalar::<_, bool>(
            "SELECT to_regclass('public.factory_gitlab_authoring_retries') IS NOT NULL",
        )
        .fetch_one(&mut *connection)
        .await?
    );
    connection.close().await?;
    pool.close().await;
    let restarted = PgPool::connect(&database.url()).await?;
    let mut connection = restarted.acquire().await?;
    assert_eq!(
        ensure_public_schema(&mut connection).await?,
        StartupSchemaOutcome::AlreadyPresent { altered: 0 }
    );
    let status_after_restart: String =
        sqlx::query_scalar("SELECT status FROM factory_deferred_decisions WHERE id=$1::uuid")
            .bind(decision_id)
            .fetch_one(&mut *connection)
            .await?;
    assert_eq!(status_after_restart, "succeeded");
    connection.close().await?;
    restarted.close().await;
    Ok(())
}

#[tokio::test]
#[ignore = "requires DATABASE_URL and SCARLETT_PARITY_DISPOSABLE_DB=yes for a fresh disposable database"]
async fn applies_schema_to_an_opted_in_empty_disposable_database() -> Result<(), Box<dyn Error>> {
    let Ok(database_url) = std::env::var("DATABASE_URL") else {
        eprintln!(
            "ignored: DATABASE_URL is absent; set it to a fresh disposable PostgreSQL database"
        );
        return Ok(());
    };
    if std::env::var("SCARLETT_PARITY_DISPOSABLE_DB").as_deref() != Ok("yes") {
        eprintln!(
            "ignored: set SCARLETT_PARITY_DISPOSABLE_DB=yes to opt in to the disposable database test"
        );
        return Ok(());
    }

    let (mut admin, options, scratch) = scratch_database(&database_url, "empty").await?;
    let mut connection = PgConnection::connect_with(&options).await?;
    let existing_tables: i64 = sqlx::query_scalar(
        "SELECT count(*)::bigint FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace WHERE n.nspname = 'public' AND c.relkind IN ('r', 'p', 'v', 'm')",
    )
    .fetch_one(&mut connection)
    .await?;
    assert_eq!(
        existing_tables, 0,
        "database must have an empty public schema"
    );

    assert_eq!(
        ensure_public_schema(&mut connection).await?,
        StartupSchemaOutcome::Created { altered: 0 }
    );
    assert_eq!(
        ensure_public_schema(&mut connection).await?,
        StartupSchemaOutcome::AlreadyPresent { altered: 0 }
    );

    let actual: Vec<String> = sqlx::query_scalar(
        "SELECT tablename FROM pg_tables WHERE schemaname = 'public' AND tablename <> 'factory_gitlab_authoring_retries' ORDER BY tablename",
    )
    .fetch_all(&mut connection)
    .await?;
    let expected: Vec<String> = include_str!("../original-tables.txt")
        .lines()
        .map(str::trim)
        .filter(|table| !table.is_empty())
        .map(str::to_owned)
        .collect();
    assert_eq!(actual, expected);
    let sidecar_exists: bool = sqlx::query_scalar(
        "SELECT to_regclass('public.factory_gitlab_authoring_retries') IS NOT NULL",
    )
    .fetch_one(&mut connection)
    .await?;
    assert!(sidecar_exists);
    connection.close().await?;
    sqlx::query(&format!("DROP DATABASE {scratch}"))
        .execute(&mut admin)
        .await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires DATABASE_URL and SCARLETT_PARITY_DISPOSABLE_DB=yes for a fresh disposable database"]
async fn applies_schema_to_a_partial_existing_schema() -> Result<(), Box<dyn Error>> {
    let Ok(database_url) = std::env::var("DATABASE_URL") else {
        eprintln!(
            "ignored: DATABASE_URL is absent; set it to a fresh disposable PostgreSQL database"
        );
        return Ok(());
    };
    if std::env::var("SCARLETT_PARITY_DISPOSABLE_DB").as_deref() != Ok("yes") {
        eprintln!(
            "ignored: set SCARLETT_PARITY_DISPOSABLE_DB=yes to opt in to the disposable database test"
        );
        return Ok(());
    }

    let (mut admin, options, scratch) = scratch_database(&database_url, "partial").await?;
    let mut connection = PgConnection::connect_with(&options).await?;

    sqlx::query(
        "CREATE TABLE IF NOT EXISTS public.factory_boards (
            id text PRIMARY KEY NOT NULL,
            org_id text NOT NULL,
            factory_project_id text NOT NULL,
            board_key text NOT NULL,
            name text NOT NULL,
            description text,
            position integer NOT NULL,
            visibility text NOT NULL,
            created_at timestamp with time zone NOT NULL DEFAULT now(),
            updated_at timestamp with time zone NOT NULL DEFAULT now(),
            deleted_at timestamp with time zone
        )",
    )
    .execute(&mut connection)
    .await?;

    sqlx::query(
        "INSERT INTO public.factory_boards (id, org_id, factory_project_id, board_key, name, position, visibility) VALUES ('board-1', 'org-1', 'proj-1', 'test-board', 'Test Board', 1, 'private')",
    )
    .execute(&mut connection)
    .await?;

    let outcome = ensure_public_schema(&mut connection).await?;
    match &outcome {
        StartupSchemaOutcome::Completed {
            missing,
            altered: _,
        } => {
            eprintln!("Completed with {} missing tables created", missing);
        }
        other => {
            return Err(format!("expected Completed, got {:?}", other).into());
        }
    }

    let row_exists: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM public.factory_boards WHERE id = 'board-1' AND name = 'Test Board')",
    )
    .fetch_one(&mut connection)
    .await?;
    assert!(
        row_exists,
        "existing row in factory_boards should be preserved"
    );

    let actual: Vec<String> = sqlx::query_scalar(
        "SELECT tablename FROM pg_tables WHERE schemaname = 'public' AND tablename <> 'factory_gitlab_authoring_retries' ORDER BY tablename",
    )
    .fetch_all(&mut connection)
    .await?;
    let expected: Vec<String> = include_str!("../original-tables.txt")
        .lines()
        .map(str::trim)
        .filter(|table| !table.is_empty())
        .map(str::to_owned)
        .collect();
    assert_eq!(actual, expected);

    let outcome2 = ensure_public_schema(&mut connection).await?;
    assert_eq!(
        outcome2,
        StartupSchemaOutcome::AlreadyPresent { altered: 0 }
    );

    connection.close().await?;
    sqlx::query(&format!("DROP DATABASE {scratch}"))
        .execute(&mut admin)
        .await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PARITY_RECONCILE_DB=yes for reconciliation integration test"]
async fn reconciles_existing_partial_mastra_table() -> Result<(), Box<dyn Error>> {
    if std::env::var("SCARLETT_PARITY_RECONCILE_DB").as_deref() != Ok("yes") {
        eprintln!("ignored: set SCARLETT_PARITY_RECONCILE_DB=yes to opt in");
        return Ok(());
    }

    let database_url = std::env::var("RECONCILE_DATABASE_URL").unwrap_or_else(|_| {
        "postgres://postgres:postgres@127.0.0.1:54361/reconcile_test".to_string()
    });
    let pool = sqlx::postgres::PgPool::connect(&database_url).await?;

    sqlx::query("DROP TABLE IF EXISTS mastra_reconcile_test CASCADE")
        .execute(&pool)
        .await?;

    sqlx::query(
        "CREATE TABLE mastra_reconcile_test (
            id TEXT PRIMARY KEY,
            status TEXT NOT NULL,
            legacy_col TEXT NOT NULL DEFAULT '',
            counter INTEGER NOT NULL DEFAULT 0
        )",
    )
    .execute(&pool)
    .await?;

    sqlx::query("INSERT INTO mastra_reconcile_test (id, status, legacy_col, counter) VALUES ('1', 'active', 'legacy', 42)")
        .execute(&pool)
        .await?;

    static TEST_COLUMNS: &[Column] = &[
        Column::new("id", ColumnType::Text).primary_key(),
        Column::new("status", ColumnType::Text),
        Column::new("added_later", ColumnType::Text).nullable(),
        Column::new("counter", ColumnType::Bigint),
    ];
    let expected_schema = CollectionSchema {
        name: "mastra_reconcile_test",
        columns: TEST_COLUMNS,
        unique_indexes: &[],
        indexes: &[],
    };

    ensure_collection(&pool, &expected_schema).await?;

    let columns: Vec<String> = sqlx::query_scalar(
        "SELECT column_name FROM information_schema.columns WHERE table_schema = 'public' AND table_name = 'mastra_reconcile_test' ORDER BY ordinal_position",
    )
    .fetch_all(&pool)
    .await?;
    assert!(
        columns.contains(&"added_later".to_string()),
        "added_later column should exist"
    );
    assert!(
        columns.contains(&"counter".to_string()),
        "counter column should exist"
    );

    let legacy_nullable: String = sqlx::query_scalar(
        "SELECT is_nullable FROM information_schema.columns WHERE table_schema = 'public' AND table_name = 'mastra_reconcile_test' AND column_name = 'legacy_col'",
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        legacy_nullable, "YES",
        "legacy_col should be nullable after reconciliation"
    );

    let counter_type: String = sqlx::query_scalar(
        "SELECT data_type FROM information_schema.columns WHERE table_schema = 'public' AND table_name = 'mastra_reconcile_test' AND column_name = 'counter'",
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        counter_type, "bigint",
        "counter should be widened to bigint"
    );

    let row: (String, String) =
        sqlx::query_as("SELECT id, status FROM mastra_reconcile_test WHERE id = '1'")
            .fetch_one(&pool)
            .await?;
    assert_eq!(row.0, "1");
    assert_eq!(row.1, "active");

    sqlx::query("DROP TABLE mastra_reconcile_test CASCADE")
        .execute(&pool)
        .await?;

    Ok(())
}

#[tokio::test]
#[ignore = "requires DATABASE_URL and SCARLETT_PARITY_DISPOSABLE_DB=yes for a fresh disposable database"]
async fn reconciling_a_fresh_original_schema_changes_nothing() -> Result<(), Box<dyn Error>> {
    let (Ok(database_url), Ok("yes")) = (
        std::env::var("DATABASE_URL"),
        std::env::var("SCARLETT_PARITY_DISPOSABLE_DB").as_deref(),
    ) else {
        eprintln!("ignored: DATABASE_URL and SCARLETT_PARITY_DISPOSABLE_DB=yes are required");
        return Ok(());
    };
    let (mut admin, options, scratch) = scratch_database(&database_url, "noop").await?;
    let mut connection = PgConnection::connect_with(&options).await?;
    let existing: i64 =
        sqlx::query_scalar("SELECT count(*)::bigint FROM pg_tables WHERE schemaname = 'public'")
            .fetch_one(&mut connection)
            .await?;
    assert_eq!(existing, 0, "scratch database must start empty");
    ensure_public_schema(&mut connection).await?;
    let snapshot = "SELECT table_name, column_name, data_type, is_nullable, coalesce(column_default, '') FROM information_schema.columns WHERE table_schema = 'public' ORDER BY 1, 2";
    let indexes = "SELECT indexdef FROM pg_indexes WHERE schemaname = 'public' ORDER BY indexdef";
    let before: Vec<(String, String, String, String, String)> =
        sqlx::query_as(snapshot).fetch_all(&mut connection).await?;
    let before_indexes: Vec<String> = sqlx::query_scalar(indexes)
        .fetch_all(&mut connection)
        .await?;

    let pool = sqlx::PgPool::connect_with(options).await?;
    let altered = super::reconcile_mastra_tables(&pool).await?;
    assert_eq!(
        altered, 0,
        "reconcile reported changes on the original's fresh schema"
    );

    let after: Vec<(String, String, String, String, String)> =
        sqlx::query_as(snapshot).fetch_all(&mut connection).await?;
    let after_indexes: Vec<String> = sqlx::query_scalar(indexes)
        .fetch_all(&mut connection)
        .await?;
    let changed: Vec<_> = before.iter().filter(|row| !after.contains(row)).collect();
    assert!(
        changed.is_empty(),
        "columns changed by reconcile: {changed:?}"
    );
    assert_eq!(before.len(), after.len(), "columns added by reconcile");
    assert_eq!(
        before_indexes, after_indexes,
        "indexes changed by reconcile"
    );
    pool.close().await;
    connection.close().await?;
    sqlx::query(&format!("DROP DATABASE {scratch}"))
        .execute(&mut admin)
        .await?;
    Ok(())
}
