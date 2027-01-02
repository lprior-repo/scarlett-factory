use std::error::Error;

use sqlx::postgres::PgConnectOptions;
use sqlx::{Connection, PgConnection, PgPool};
use std::str::FromStr;

use super::{
    PERFORMANCE_INDEX_LOCK, StartupSchemaOutcome,
    ensure_public_schema, sources,
};
use scarlett_runtime::api_runs::{Deletion, Scope, delete};
use scarlett_runtime::pg::collection::{CollectionSchema, Column, ColumnType, ensure_collection};
use uuid::Uuid;

#[path = "workspace-timeout-tests.rs"]
mod workspace_timeout_tests;
#[path = "project-schema-tests.rs"]
mod project_schema_tests;
#[path = "retire-worker-records-tests.rs"]
mod retire_worker_records_tests;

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

    pub(crate) async fn empty(tag: &str) -> Result<Option<Self>, Box<dyn Error>> {
        let Ok(database_url) = std::env::var("DATABASE_URL") else {
            eprintln!(
                "ignored: DATABASE_URL is absent; set it to a fresh disposable PostgreSQL database"
            );
            return Ok(None);
        };
        if std::env::var("SCARLETT_TEST_DISPOSABLE_DB").as_deref() != Ok("yes") {
            eprintln!(
                "ignored: set SCARLETT_TEST_DISPOSABLE_DB=yes to opt in to the disposable database test"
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

pub(super) async fn assert_step_attempt_times(
    connection: &mut PgConnection,
) -> Result<(), Box<dyn Error>> {
    let columns: Vec<(String, String, String)> = sqlx::query_as(
        "SELECT column_name, data_type, is_nullable FROM information_schema.columns \
         WHERE table_schema = 'flow' AND table_name = 'step' \
         AND column_name IN ('started_at', 'finished_at') ORDER BY column_name",
    )
    .fetch_all(&mut *connection)
    .await?;
    assert_eq!(
        columns,
        [
            (
                "finished_at".to_owned(),
                "timestamp with time zone".to_owned(),
                "YES".to_owned()
            ),
            (
                "started_at".to_owned(),
                "timestamp with time zone".to_owned(),
                "YES".to_owned()
            ),
        ]
    );
    let indexed: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM pg_indexes WHERE schemaname = 'flow' \
         AND tablename = 'step' AND indexname = 'step_active_times')",
    )
    .fetch_one(&mut *connection)
    .await?;
    assert!(indexed);
    Ok(())
}

async fn assert_agent_run_tools_column(
    connection: &mut PgConnection,
) -> Result<(), Box<dyn Error>> {
    let column: Option<(String, String, String)> = sqlx::query_as(
        "SELECT data_type, is_nullable, column_default FROM information_schema.columns \
         WHERE table_schema = 'public' AND table_name = 'scarlett_api_credentials' \
         AND column_name = 'sandbox_inventory'",
    )
    .fetch_optional(&mut *connection)
    .await?;
    assert_eq!(
        column,
        Some(("boolean".to_owned(), "NO".to_owned(), "false".to_owned()))
    );
    Ok(())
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
fn created_tables_match_the_pinned_manifest() {
    let mut actual = sources::created_tables();
    let mut expected: Vec<String> = include_str!("../../../../assets/original-tables.txt")
        .lines()
        .map(str::trim)
        .filter(|table| !table.is_empty())
        .map(str::to_owned)
        .collect();
    actual.sort();
    expected.sort();

    assert_eq!(expected.len(), 102);
    assert_eq!(actual.len(), expected.len());
    assert_eq!(actual, expected);
}

fn installed_tables(mut base: Vec<String>) -> Vec<String> {
    base.extend([
        "engineering_finding_revisions".to_owned(),
        "engineering_inputs".to_owned(),
        "engineering_work".to_owned(),
        "engineering_notices".to_owned(),
        "scarlett_protected_publication_effects".to_owned(),
        "scarlett_schema_upgrades".to_owned(),
        "scarlett_project_classifiers".to_owned(),
        "factory_verification_rejections".to_owned(),
        "factory_work_item_attempt_archive".to_owned(),
        "factory_work_item_funding".to_owned(),
        "factory_work_item_funding_reconciliations".to_owned(),
        "factory_work_item_funding_reservations".to_owned(),
        "factory_work_item_funding_tickets".to_owned(),
        "gitlab_notification_deliveries".to_owned(),
        "gitlab_notification_delivery_backfill".to_owned(),
        "scarlett_responses".to_owned(),
        "scarlett_response_members".to_owned(),
        "scarlett_controller_turn_budgets".to_owned(),
        "scarlett_api_runs".to_owned(),
        "scarlett_api_run_alias".to_owned(),
        "scarlett_api_run_records".to_owned(),
        "scarlett_provider_accounts".to_owned(),
        "scarlett_agent_model_selections".to_owned(),
        "factory_manual_run_consents".to_owned(),
        "scarlett_install_session".to_owned(),
        "scarlett_api_run_pull_requests".to_owned(),
        "scarlett_mcp_tasks".to_owned(),
        "scarlett_api_runs".to_owned(),
        "scarlett_api_run_alias".to_owned(),
        "scarlett_api_run_records".to_owned(),
        "scarlett_trace_score_jobs".to_owned(),
        "scarlett_api_credentials".to_owned(),
        "scarlett_environment_revisions".to_owned(),
        "scarlett_mcp_server_revisions".to_owned(),
        "scarlett_api_secrets".to_owned(),
        "scarlett_api_variables".to_owned(),
        "scarlett_api_environments".to_owned(),
        "scarlett_api_mcp_servers".to_owned(),
        "factory_publication_receipts".to_owned(),
        "factory_trial_manifests".to_owned(),
        "factory_trial_acceptances".to_owned(),
        "factory_trial_accepted_integrations".to_owned(),
        "factory_benchmark_plans".to_owned(),
        "factory_benchmark_reports".to_owned(),
        "factory_scheduler_workers".to_owned(),
        "factory_scheduler_partitions".to_owned(),
        "factory_scheduler_grants".to_owned(),
        "factory_scheduler_decisions".to_owned(),
        "factory_scheduler_measurements".to_owned(),
        "scarlett_worker_identities".to_owned(),
        "scarlett_api_automations".to_owned(),
        "scarlett_api_automation_triggers".to_owned(),
        "scarlett_api_automation_runs".to_owned(),
    ]);
    base.sort_unstable();
    base
}

#[tokio::test]
#[ignore = "requires DATABASE_URL and SCARLETT_TEST_DISPOSABLE_DB=yes for a fresh disposable database"]
async fn performance_query_indexes_are_installed_idempotently() -> Result<(), Box<dyn Error>> {
    let Some(lab) = Lab::open("performance_query_indexes").await? else {
        return Ok(());
    };
    ensure_public_schema(&mut *lab.pool.acquire().await?).await?;
    sqlx::query("CREATE TABLE public.performance_index_interruption_probe (key text NOT NULL)")
        .execute(&lab.pool)
        .await?;
    sqlx::query("INSERT INTO public.performance_index_interruption_probe (key) VALUES ('a'), ('a')")
        .execute(&lab.pool)
        .await?;
    let mut interrupted = lab.pool.acquire().await?;
    let invalid = sqlx::query(
        "CREATE UNIQUE INDEX CONCURRENTLY factory_projects_org_updated_id_idx \
         ON public.performance_index_interruption_probe (key)",
    )
    .execute(&mut *interrupted)
    .await;
    assert!(invalid.is_err());
    drop(interrupted);
    let invalid: bool = sqlx::query_scalar(
        "SELECT NOT i.indisvalid FROM pg_index i \
         JOIN pg_class c ON c.oid = i.indexrelid \
         WHERE c.relname = 'factory_projects_org_updated_id_idx'",
    )
    .fetch_one(&lab.pool)
    .await?;
    assert!(invalid);
    sqlx::query(
        "CREATE INDEX scarlett_api_run_alias_run \
         ON public.scarlett_api_run_alias (org, project_id, run_id)",
    )
    .execute(&lab.pool)
    .await?;
    install_indexes(&lab.pool).await?;
    install_indexes(&lab.pool).await?;
    let expected = [
        "factory_open_runs_org_project_open_idx",
        "factory_project_repositories_id_text_idx",
        "factory_project_source_control_connections_id_text_idx",
        "factory_projects_org_updated_id_idx",
        "factory_work_items_id_text_idx",
        "scarlett_api_run_alias_run_alias",
        "scarlett_messages_physical_order_idx",
        "source_control_sessions_org_project_idx",
    ];
    let mut actual: Vec<String> = sqlx::query_scalar(
        "SELECT indexname FROM pg_indexes \
         WHERE schemaname = 'public' AND indexname = ANY($1) ORDER BY indexname",
    )
    .bind(expected)
    .fetch_all(&lab.pool)
    .await?;
    actual.sort();
    assert_eq!(actual, expected);
    let invalid: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM pg_index i \
         JOIN pg_class c ON c.oid = i.indexrelid \
         JOIN pg_namespace n ON n.oid = c.relnamespace \
         WHERE n.nspname = 'public' AND c.relname = ANY($1) AND NOT i.indisvalid",
    )
    .bind(expected)
    .fetch_one(&lab.pool)
    .await?;
    assert_eq!(invalid, 0);
    let redundant: bool = sqlx::query_scalar(
        "SELECT to_regclass('public.scarlett_api_run_alias_run') IS NOT NULL",
    )
    .fetch_one(&lab.pool)
    .await?;
    assert!(!redundant);
    sqlx::query("DROP TABLE public.performance_index_interruption_probe")
        .execute(&lab.pool)
        .await?;
    lab.finish().await
}

async fn install_indexes(pool: &PgPool) -> Result<(), Box<dyn Error>> {
    super::ensure_performance_indexes(super::performance_index_pool(pool).await?).await;
    Ok(())
}

async fn index_present(pool: &PgPool, name: &str) -> Result<bool, Box<dyn Error>> {
    Ok(sqlx::query_scalar("SELECT to_regclass('public.' || $1::text) IS NOT NULL")
        .bind(name)
        .fetch_one(pool)
        .await?)
}

#[tokio::test]
#[ignore = "requires DATABASE_URL and SCARLETT_TEST_DISPOSABLE_DB=yes for a fresh disposable database"]
async fn alias_index_survives_until_its_replacement_is_valid() -> Result<(), Box<dyn Error>> {
    let Some(lab) = Lab::open("performance_index_alias_guard").await? else {
        return Ok(());
    };
    sqlx::query(
        "CREATE INDEX scarlett_api_run_alias_run \
         ON public.scarlett_api_run_alias (org, project_id, run_id)",
    )
    .execute(&lab.pool)
    .await?;
    sqlx::query("CREATE TABLE public.scarlett_api_run_alias_run_alias (key text)")
        .execute(&lab.pool)
        .await?;
    install_indexes(&lab.pool).await?;
    assert!(index_present(&lab.pool, "scarlett_api_run_alias_run").await?);
    sqlx::query("DROP TABLE public.scarlett_api_run_alias_run_alias")
        .execute(&lab.pool)
        .await?;
    install_indexes(&lab.pool).await?;
    assert!(index_present(&lab.pool, "scarlett_api_run_alias_run_alias").await?);
    assert!(!index_present(&lab.pool, "scarlett_api_run_alias_run").await?);
    lab.finish().await
}

#[tokio::test]
#[ignore = "requires DATABASE_URL and SCARLETT_TEST_DISPOSABLE_DB=yes for a fresh disposable database"]
async fn maintenance_connection_does_not_inherit_startup_timeouts() -> Result<(), Box<dyn Error>> {
    let Some(mut lab) = Lab::empty("performance_index_timeouts").await? else {
        return Ok(());
    };
    sqlx::query(&format!("ALTER DATABASE {} SET lock_timeout = '30s'", lab.name))
        .execute(&mut lab.admin)
        .await?;
    sqlx::query(&format!(
        "ALTER DATABASE {} SET statement_timeout = '30s'",
        lab.name
    ))
    .execute(&mut lab.admin)
    .await?;
    let mut plain = PgConnection::connect_with(&lab.pool.connect_options()).await?;
    let inherited_lock_timeout: String = sqlx::query_scalar("SHOW lock_timeout")
        .fetch_one(&mut plain)
        .await?;
    let inherited_statement_timeout: String = sqlx::query_scalar("SHOW statement_timeout")
        .fetch_one(&mut plain)
        .await?;
    assert_eq!(inherited_lock_timeout, "30s");
    assert_eq!(inherited_statement_timeout, "30s");
    plain.close().await?;
    let indexes = super::performance_index_pool(&lab.pool).await?;
    let mut connection = indexes.acquire().await?;
    let lock_timeout: String = sqlx::query_scalar("SHOW lock_timeout")
        .fetch_one(&mut *connection)
        .await?;
    let statement_timeout: String = sqlx::query_scalar("SHOW statement_timeout")
        .fetch_one(&mut *connection)
        .await?;
    assert_eq!(lock_timeout, "0");
    assert_eq!(statement_timeout, "0");
    drop(connection);
    indexes.close().await;
    lab.finish().await
}

#[tokio::test]
#[ignore = "requires DATABASE_URL and SCARLETT_TEST_DISPOSABLE_DB=yes for a fresh disposable database"]
async fn index_maintenance_waits_for_another_server() -> Result<(), Box<dyn Error>> {
    let Some(lab) = Lab::open("performance_index_advisory_guard").await? else {
        return Ok(());
    };
    let mut held = lab.pool.acquire().await?;
    sqlx::query("SELECT pg_advisory_lock($1)")
        .bind(PERFORMANCE_INDEX_LOCK)
        .execute(&mut *held)
        .await?;
    let pool = lab.pool.clone();
    let waiting = tokio::spawn(async move {
        if let Err(error) = install_indexes(&pool).await {
            eprintln!("index installation failed: {error}");
        }
    });
    tokio::time::sleep(std::time::Duration::from_millis(250)).await;
    assert!(!index_present(&lab.pool, "factory_projects_org_updated_id_idx").await?);
    sqlx::query("SELECT pg_advisory_unlock($1)")
        .bind(PERFORMANCE_INDEX_LOCK)
        .execute(&mut *held)
        .await?;
    waiting.await?;
    assert!(index_present(&lab.pool, "factory_projects_org_updated_id_idx").await?);
    let acquired: bool = sqlx::query_scalar("SELECT pg_try_advisory_lock($1)")
        .bind(PERFORMANCE_INDEX_LOCK)
        .fetch_one(&mut *held)
        .await?;
    assert!(acquired, "installer kept its advisory lock after finishing");
    sqlx::query("SELECT pg_advisory_unlock($1)")
        .bind(PERFORMANCE_INDEX_LOCK)
        .execute(&mut *held)
        .await?;
    drop(held);
    lab.finish().await
}

#[tokio::test]
#[ignore = "requires DATABASE_URL and SCARLETT_TEST_DISPOSABLE_DB=yes for a fresh disposable database"]
async fn applies_schema_to_an_opted_in_empty_disposable_database() -> Result<(), Box<dyn Error>> {
    let Ok(database_url) = std::env::var("DATABASE_URL") else {
        eprintln!(
            "ignored: DATABASE_URL is absent; set it to a fresh disposable PostgreSQL database"
        );
        return Ok(());
    };
    if std::env::var("SCARLETT_TEST_DISPOSABLE_DB").as_deref() != Ok("yes") {
        eprintln!(
            "ignored: set SCARLETT_TEST_DISPOSABLE_DB=yes to opt in to the disposable database test"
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
        "SELECT tablename FROM pg_tables WHERE schemaname = 'public' ORDER BY tablename",
    )
    .fetch_all(&mut connection)
    .await?;
    let expected: Vec<String> = include_str!("../../../../assets/original-tables.txt")
        .lines()
        .map(str::trim)
        .filter(|table| !table.is_empty())
        .map(str::to_owned)
        .collect();
    assert_eq!(actual, installed_tables(expected));
    let api_run_flow_fk: bool = sqlx::query_scalar(
        "SELECT EXISTS (
             SELECT 1 FROM pg_constraint
             WHERE conrelid = 'public.scarlett_api_runs'::regclass
               AND conname = 'scarlett_api_runs_flow_run_fk'
               AND confrelid = 'flow.run'::regclass
               AND contype = 'f'
         )",
    )
    .fetch_one(&mut connection)
    .await?;
    assert!(api_run_flow_fk);
    let lineage_columns_are_nullable: bool = sqlx::query_scalar(
        "SELECT count(*) = 3 AND bool_and(is_nullable = 'YES')
         FROM information_schema.columns
         WHERE table_schema = 'public' AND table_name = 'factory_pending_starts'
           AND column_name IN ('work_item_generation', 'observed_parent', 'attempt_ordinal')",
    )
    .fetch_one(&mut connection)
    .await?;
    assert!(lineage_columns_are_nullable);
    assert_agent_run_tools_column(&mut connection).await?;
    assert_step_attempt_times(&mut connection).await?;
    connection.close().await?;
    sqlx::query(&format!("DROP DATABASE {scratch}"))
        .execute(&mut admin)
        .await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires DATABASE_URL and SCARLETT_TEST_DISPOSABLE_DB=yes for a fresh disposable database"]
async fn production_schema_supports_api_run_delete() -> Result<(), Box<dyn Error>> {
    let Some(lab) = Lab::open("api_run_delete").await? else {
        return Ok(());
    };
    let result = async {
        let run = Uuid::new_v4();
        let scope = Scope::new("acme", "demo")?;
        sqlx::query("INSERT INTO flow.graph (digest, source, body) VALUES ($1, $2, $3)")
            .bind(vec![7_u8; 32])
            .bind("finish: done\nnodes:\n  done:\n    step: noop\n")
            .bind(vec![1_u8])
            .execute(&lab.pool)
            .await?;
        sqlx::query(
            "INSERT INTO flow.run
                 (run_id, shard, project_id, start_key, graph_digest, engine_version)
             VALUES ($1, 0, 'demo', 'production-delete', $2, 1)",
        )
        .bind(run)
        .bind(vec![7_u8; 32])
        .execute(&lab.pool)
        .await?;
        sqlx::query(
            "INSERT INTO public.scarlett_api_runs
                 (org, project_id, run_id, request_digest, title)
             VALUES ('acme', 'demo', $1, $2, 'production delete')",
        )
        .bind(run)
        .bind(vec![8_u8; 32])
        .execute(&lab.pool)
        .await?;

        assert_eq!(
            delete(&lab.pool, &scope, run, true).await?,
            Deletion::Deleted
        );
        let remaining: i64 = sqlx::query_scalar(
            "SELECT (SELECT count(*) FROM flow.run WHERE run_id = $1)
                   + (SELECT count(*) FROM public.scarlett_api_runs WHERE run_id = $1)",
        )
        .bind(run)
        .fetch_one(&lab.pool)
        .await?;
        assert_eq!(remaining, 0);
        Ok::<_, Box<dyn Error>>(())
    }
    .await;
    let cleanup = lab.finish().await;
    result.and(cleanup)
}

#[tokio::test]
#[ignore = "requires DATABASE_URL and SCARLETT_TEST_DISPOSABLE_DB=yes for a fresh disposable database"]
async fn installs_response_lineage_on_an_existing_base_schema_without_backfill()
-> Result<(), Box<dyn Error>> {
    let Some(lab) = Lab::empty("response_lineage_upgrade").await? else {
        return Ok(());
    };
    let result = async {
        let mut connection = lab.pool.acquire().await?;
        for statement in sources::statements() {
            sqlx::query(statement).execute(&mut *connection).await?;
        }
        assert!(
            scarlett_runtime::pg::scarlett_memory::ensure_thread(&lab.pool, "legacy", "owner")
                .await?
        );
        let older_data = scarlett_runtime::pg::scarlett_memory::NewMessage {
            id: "legacy-assistant",
            thread_id: "legacy",
            resource_id: "owner",
            role: "assistant",
            content: r#"{"metadata":{"scarlett":{"response":{"agentId":"legacy"}}}}"#,
            created_at: None,
        };
        scarlett_runtime::pg::scarlett_memory::append_turn(&lab.pool, &[older_data], None).await?;
        assert_eq!(
            ensure_public_schema(&mut connection).await?,
            StartupSchemaOutcome::AlreadyPresent { altered: 0 },
        );
        let lineage_columns_are_nullable: bool = sqlx::query_scalar(
            "SELECT count(*) = 3 AND bool_and(is_nullable = 'YES')
             FROM information_schema.columns
             WHERE table_schema = 'public' AND table_name = 'factory_pending_starts'
               AND column_name IN ('work_item_generation', 'observed_parent', 'attempt_ordinal')",
        )
        .fetch_one(&mut *connection)
        .await?;
        assert!(lineage_columns_are_nullable);
        let mut tx = lab.pool.begin().await?;
        let original: String =
            sqlx::query_scalar("SELECT content FROM public.scarlett_messages WHERE id = $1")
                .bind(older_data.id)
                .fetch_one(&mut *tx)
                .await?;
        assert_eq!(original, older_data.content);
        assert!(
            scarlett_runtime::pg::responses_lineage::get_in(&mut tx, older_data.id)
                .await?
                .is_none()
        );
        tx.commit().await?;
        Ok(())
    }
    .await;
    let cleanup = lab.finish().await;
    result.and(cleanup)
}

#[tokio::test]
#[ignore = "requires DATABASE_URL and SCARLETT_TEST_DISPOSABLE_DB=yes for a fresh disposable database"]
async fn applies_schema_to_a_partial_existing_schema() -> Result<(), Box<dyn Error>> {
    let Ok(database_url) = std::env::var("DATABASE_URL") else {
        eprintln!(
            "ignored: DATABASE_URL is absent; set it to a fresh disposable PostgreSQL database"
        );
        return Ok(());
    };
    if std::env::var("SCARLETT_TEST_DISPOSABLE_DB").as_deref() != Ok("yes") {
        eprintln!(
            "ignored: set SCARLETT_TEST_DISPOSABLE_DB=yes to opt in to the disposable database test"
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
        "SELECT tablename FROM pg_tables WHERE schemaname = 'public' ORDER BY tablename",
    )
    .fetch_all(&mut connection)
    .await?;
    let expected: Vec<String> = include_str!("../../../../assets/original-tables.txt")
        .lines()
        .map(str::trim)
        .filter(|table| !table.is_empty())
        .map(str::to_owned)
        .collect();
    assert_eq!(actual, installed_tables(expected));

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
#[ignore = "requires DATABASE_URL and SCARLETT_TEST_DISPOSABLE_DB=yes for a fresh disposable database"]
async fn adds_missing_claim_generations_without_resetting_existing_rows_or_generations()
-> Result<(), Box<dyn Error>> {
    let Some(lab) = Lab::open("claim_generation_upgrade").await? else {
        return Ok(());
    };
    let result = async {
        let mut connection = lab.pool.acquire().await?;
        let decision_id = "10000000-0000-0000-0000-000000000001";
        let start_id = "20000000-0000-0000-0000-000000000002";
        sqlx::query(
            "INSERT INTO public.factory_deferred_decisions
             (id, org_id, factory_project_id, evaluation_id, idempotency_key,
              causal_chain, decision, status, attempts, delivery_generation,
              available_at, created_at, updated_at)
             VALUES ($1::uuid, 'org', 'project', 'evaluation', 'legacy-decision',
                     '{}'::jsonb, '{}'::jsonb, 'pending', 0, 4, now(), now(), now())",
        )
        .bind(decision_id)
        .execute(&mut *connection)
        .await?;
        sqlx::query(
            "INSERT INTO public.factory_pending_starts
             (id, org_id, factory_project_id, binding_id, kickoff_key, status,
              attempts, available_at, created_at, updated_at)
             VALUES ($1::uuid, 'org', 'project', 'binding', 'legacy-start',
                     'pending', 0, now(), now(), now())",
        )
        .bind(start_id)
        .execute(&mut *connection)
        .await?;

        sqlx::query("ALTER TABLE public.factory_deferred_decisions DROP COLUMN claim_generation")
            .execute(&mut *connection)
            .await?;
        sqlx::query("ALTER TABLE public.factory_pending_starts DROP COLUMN claim_generation")
            .execute(&mut *connection)
            .await?;

        assert_eq!(
            ensure_public_schema(&mut connection).await?,
            StartupSchemaOutcome::AlreadyPresent { altered: 0 },
        );
        let older_generations: (i64, i64, i32) = sqlx::query_as(
            "SELECT d.claim_generation, s.claim_generation, d.delivery_generation
             FROM public.factory_deferred_decisions d
             CROSS JOIN public.factory_pending_starts s
             WHERE d.id = $1::uuid AND s.id = $2::uuid",
        )
        .bind(decision_id)
        .bind(start_id)
        .fetch_one(&mut *connection)
        .await?;
        assert_eq!(older_generations, (0, 0, 4));

        sqlx::query(
            "UPDATE public.factory_deferred_decisions
             SET claim_generation = 13, delivery_generation = 7 WHERE id = $1::uuid",
        )
        .bind(decision_id)
        .execute(&mut *connection)
        .await?;
        sqlx::query(
            "UPDATE public.factory_pending_starts SET claim_generation = 19 WHERE id = $1::uuid",
        )
        .bind(start_id)
        .execute(&mut *connection)
        .await?;
        assert_eq!(
            ensure_public_schema(&mut connection).await?,
            StartupSchemaOutcome::AlreadyPresent { altered: 0 },
        );
        let retained_generations: (i64, i64, i32) = sqlx::query_as(
            "SELECT d.claim_generation, s.claim_generation, d.delivery_generation
             FROM public.factory_deferred_decisions d
             CROSS JOIN public.factory_pending_starts s
             WHERE d.id = $1::uuid AND s.id = $2::uuid",
        )
        .bind(decision_id)
        .bind(start_id)
        .fetch_one(&mut *connection)
        .await?;
        assert_eq!(retained_generations, (13, 19, 7));
        Ok::<_, Box<dyn Error>>(())
    }
    .await;
    let cleanup = lab.finish().await;
    result.and(cleanup)
}

#[tokio::test]
#[ignore = "requires DATABASE_URL and SCARLETT_TEST_DISPOSABLE_DB=yes for a fresh disposable database"]
async fn restores_one_missing_claim_generation_without_resetting_the_other_queue()
-> Result<(), Box<dyn Error>> {
    let Some(lab) = Lab::open("single_claim_generation_upgrade").await? else {
        return Ok(());
    };
    let result = async {
        let mut connection = lab.pool.acquire().await?;
        let decision_id = "30000000-0000-0000-0000-000000000003";
        let start_id = "40000000-0000-0000-0000-000000000004";
        sqlx::query(
            "INSERT INTO public.factory_deferred_decisions
             (id, org_id, factory_project_id, evaluation_id, idempotency_key,
              causal_chain, decision, status, attempts, delivery_generation,
              available_at, created_at, updated_at)
             VALUES ($1::uuid, 'org', 'project', 'evaluation', 'legacy-decision',
                     '{}'::jsonb, '{}'::jsonb, 'pending', 0, 4, now(), now(), now())",
        )
        .bind(decision_id)
        .execute(&mut *connection)
        .await?;
        sqlx::query(
            "INSERT INTO public.factory_pending_starts
             (id, org_id, factory_project_id, binding_id, kickoff_key, status,
              attempts, available_at, created_at, updated_at)
             VALUES ($1::uuid, 'org', 'project', 'binding', 'legacy-start',
                     'pending', 0, now(), now(), now())",
        )
        .bind(start_id)
        .execute(&mut *connection)
        .await?;
        sqlx::query(
            "UPDATE public.factory_deferred_decisions
             SET claim_generation = 23, delivery_generation = 11 WHERE id = $1::uuid",
        )
        .bind(decision_id)
        .execute(&mut *connection)
        .await?;
        sqlx::query("ALTER TABLE public.factory_pending_starts DROP COLUMN claim_generation")
            .execute(&mut *connection)
            .await?;

        ensure_public_schema(&mut connection).await?;
        let retained: (String, i64, i32, String, i64) = sqlx::query_as(
            "SELECT d.id::text, d.claim_generation, d.delivery_generation,
                    s.id::text, s.claim_generation
             FROM public.factory_deferred_decisions d
             CROSS JOIN public.factory_pending_starts s
             WHERE d.id = $1::uuid AND s.id = $2::uuid",
        )
        .bind(decision_id)
        .bind(start_id)
        .fetch_one(&mut *connection)
        .await?;
        assert_eq!(
            retained,
            (decision_id.to_owned(), 23, 11, start_id.to_owned(), 0)
        );
        Ok::<_, Box<dyn Error>>(())
    }
    .await;
    let cleanup = lab.finish().await;
    result.and(cleanup)
}

#[tokio::test]
#[ignore = "requires DATABASE_URL and SCARLETT_TEST_DISPOSABLE_DB=yes for a fresh disposable database"]
async fn adds_a_non_unique_kickoff_key_index_without_changing_tenant_uniqueness()
-> Result<(), Box<dyn Error>> {
    let Some(lab) = Lab::empty("kickoff_key_index_upgrade").await? else {
        return Ok(());
    };
    let result = async {
        let mut connection = lab.pool.acquire().await?;
        for statement in sources::statements() {
            sqlx::query(statement).execute(&mut *connection).await?;
        }
        let definitions = "SELECT indexdef FROM pg_indexes
             WHERE schemaname = 'public' AND tablename = 'factory_pending_starts'
             ORDER BY indexname";
        let tenant_unique = "CREATE UNIQUE INDEX factory_pending_starts_tenant_kickoff_unique \
             ON public.factory_pending_starts USING btree (org_id, factory_project_id, kickoff_key)";
        let older_data: Vec<String> = sqlx::query_scalar(definitions)
            .fetch_all(&mut *connection)
            .await?;
        assert!(older_data.iter().any(|definition| definition == tenant_unique));
        assert!(
            !older_data
                .iter()
                .any(|definition| definition.ends_with("USING btree (kickoff_key)")),
            "the pinned fragments must not already carry the kickoff-key index"
        );

        assert_eq!(
            ensure_public_schema(&mut connection).await?,
            StartupSchemaOutcome::AlreadyPresent { altered: 0 },
        );
        let upgraded: Vec<String> = sqlx::query_scalar(definitions)
            .fetch_all(&mut *connection)
            .await?;
        assert!(
            older_data.iter().all(|definition| upgraded.contains(definition)),
            "no existing index may be rewritten"
        );
        let added: Vec<&String> = upgraded
            .iter()
            .filter(|definition| !older_data.contains(definition))
            .collect();
        assert_eq!(added.len(), 1, "exactly one index is added: {added:?}");
        assert!(
            added[0].starts_with("CREATE INDEX factory_pending_starts_kickoff_key_idx ON ")
                && added[0].ends_with("USING btree (kickoff_key)"),
            "unexpected definition: {}",
            added[0]
        );
        assert_eq!(
            ensure_public_schema(&mut connection).await?,
            StartupSchemaOutcome::AlreadyPresent { altered: 0 },
        );
        let repeated: Vec<String> = sqlx::query_scalar(definitions)
            .fetch_all(&mut *connection)
            .await?;
        assert_eq!(repeated, upgraded);

        let insert = "INSERT INTO public.factory_pending_starts
             (id, org_id, factory_project_id, binding_id, kickoff_key, status,
              attempts, available_at, created_at, updated_at)
             VALUES ($1::uuid, 'org', $2, 'binding', 'shared-kickoff', 'pending',
                     0, now(), now(), now())";
        for (id, project) in [
            ("50000000-0000-0000-0000-000000000001", "project-a"),
            ("50000000-0000-0000-0000-000000000002", "project-b"),
        ] {
            sqlx::query(insert)
                .bind(id)
                .bind(project)
                .execute(&mut *connection)
                .await?;
        }
        let duplicate = sqlx::query(insert)
            .bind("50000000-0000-0000-0000-000000000003")
            .bind("project-a")
            .execute(&mut *connection)
            .await;
        match duplicate {
            Err(sqlx::Error::Database(db)) => assert_eq!(
                db.code().as_deref(),
                Some("23505"),
                "a repeated kickoff key inside one scope must stay rejected"
            ),
            Err(other) => {
                return Err(format!("unexpected duplicate failure: {other:?}").into());
            }
            Ok(_) => return Err("a repeated kickoff key inside one scope must fail".into()),
        }
        Ok::<_, Box<dyn Error>>(())
    }
    .await;
    let cleanup = lab.finish().await;
    result.and(cleanup)
}

#[tokio::test]
#[ignore = "requires SCARLETT_TEST_RECONCILE_DB=yes for reconciliation integration test"]
async fn reconciles_existing_partial_scarlett_table() -> Result<(), Box<dyn Error>> {
    if std::env::var("SCARLETT_TEST_RECONCILE_DB").as_deref() != Ok("yes") {
        eprintln!("ignored: set SCARLETT_TEST_RECONCILE_DB=yes to opt in");
        return Ok(());
    }

    let database_url = std::env::var("RECONCILE_DATABASE_URL").unwrap_or_else(|_| {
        "postgres://postgres:postgres@127.0.0.1:54361/reconcile_test".to_string()
    });
    let pool = sqlx::postgres::PgPool::connect(&database_url).await?;

    sqlx::query("DROP TABLE IF EXISTS scarlett_reconcile_test CASCADE")
        .execute(&pool)
        .await?;

    sqlx::query(
        "CREATE TABLE scarlett_reconcile_test (
            id TEXT PRIMARY KEY,
            status TEXT NOT NULL,
            legacy_col TEXT NOT NULL DEFAULT '',
            counter INTEGER NOT NULL DEFAULT 0
        )",
    )
    .execute(&pool)
    .await?;

    sqlx::query("INSERT INTO scarlett_reconcile_test (id, status, legacy_col, counter) VALUES ('1', 'active', 'legacy', 42)")
        .execute(&pool)
        .await?;

    static TEST_COLUMNS: &[Column] = &[
        Column::new("id", ColumnType::Text).primary_key(),
        Column::new("status", ColumnType::Text),
        Column::new("added_later", ColumnType::Text).nullable(),
        Column::new("counter", ColumnType::Bigint),
    ];
    let expected_schema = CollectionSchema {
        name: "scarlett_reconcile_test",
        columns: TEST_COLUMNS,
        unique_indexes: &[],
        indexes: &[],
    };

    ensure_collection(&pool, &expected_schema).await?;

    let columns: Vec<String> = sqlx::query_scalar(
        "SELECT column_name FROM information_schema.columns WHERE table_schema = 'public' AND table_name = 'scarlett_reconcile_test' ORDER BY ordinal_position",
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

    let older_nullable: String = sqlx::query_scalar(
        "SELECT is_nullable FROM information_schema.columns WHERE table_schema = 'public' AND table_name = 'scarlett_reconcile_test' AND column_name = 'legacy_col'",
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        older_nullable, "YES",
        "legacy_col should be nullable after reconciliation"
    );

    let counter_type: String = sqlx::query_scalar(
        "SELECT data_type FROM information_schema.columns WHERE table_schema = 'public' AND table_name = 'scarlett_reconcile_test' AND column_name = 'counter'",
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        counter_type, "bigint",
        "counter should be widened to bigint"
    );

    let row: (String, String) =
        sqlx::query_as("SELECT id, status FROM scarlett_reconcile_test WHERE id = '1'")
            .fetch_one(&pool)
            .await?;
    assert_eq!(row.0, "1");
    assert_eq!(row.1, "active");

    sqlx::query("DROP TABLE scarlett_reconcile_test CASCADE")
        .execute(&pool)
        .await?;

    Ok(())
}

#[tokio::test]
#[ignore = "requires DATABASE_URL and SCARLETT_TEST_DISPOSABLE_DB=yes for a fresh disposable database"]
async fn reconciling_a_fresh_original_schema_changes_nothing() -> Result<(), Box<dyn Error>> {
    let (Ok(database_url), Ok("yes")) = (
        std::env::var("DATABASE_URL"),
        std::env::var("SCARLETT_TEST_DISPOSABLE_DB").as_deref(),
    ) else {
        eprintln!("ignored: DATABASE_URL and SCARLETT_TEST_DISPOSABLE_DB=yes are required");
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
    let altered = super::reconcile_scarlett_tables(&pool).await?;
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

/// Older pre-owner scarlett_scorers shape: the canonical DDL without the
/// "userId" owner column, as found on databases created before this change.
const OLDER_SCORERS_DDL: &str = r#"CREATE TABLE IF NOT EXISTS public.scarlett_scorers (
    id text NOT NULL,
    "scorerId" text NOT NULL,
    "traceId" text,
    "spanId" text,
    "runId" text NOT NULL,
    scorer jsonb NOT NULL,
    "preprocessStepResult" jsonb,
    "extractStepResult" jsonb,
    "analyzeStepResult" jsonb,
    score double precision NOT NULL,
    reason text,
    metadata jsonb,
    "preprocessPrompt" text,
    "extractPrompt" text,
    "generateScorePrompt" text,
    "generateReasonPrompt" text,
    "analyzePrompt" text,
    "reasonPrompt" text,
    input jsonb NOT NULL,
    output jsonb NOT NULL,
    "additionalContext" jsonb,
    "requestContext" jsonb,
    "entityType" text,
    entity jsonb,
    "entityId" text,
    source text NOT NULL,
    "resourceId" text,
    "threadId" text,
    "organizationId" text,
    "projectId" text,
    "batchId" text,
    "datasetId" text,
    "datasetItemId" text,
    "createdAt" timestamp without time zone NOT NULL,
    "updatedAt" timestamp without time zone NOT NULL,
    "createdAtZ" timestamp with time zone DEFAULT now(),
    "updatedAtZ" timestamp with time zone DEFAULT now(),
    CONSTRAINT scarlett_scorers_pkey PRIMARY KEY (id)
)"#;

#[tokio::test]
#[ignore = "requires DATABASE_URL and SCARLETT_TEST_DISPOSABLE_DB=yes for a fresh disposable database"]
async fn upgraded_scarlett_scorers_preserves_older_rows_and_adds_nullable_owner_column()
-> Result<(), Box<dyn Error>> {
    let (Ok(database_url), Ok("yes")) = (
        std::env::var("DATABASE_URL"),
        std::env::var("SCARLETT_TEST_DISPOSABLE_DB").as_deref(),
    ) else {
        eprintln!("ignored: DATABASE_URL and SCARLETT_TEST_DISPOSABLE_DB=yes are required");
        return Ok(());
    };
    let (mut admin, options, scratch) = scratch_database(&database_url, "scorers_upgrade").await?;
    let mut connection = PgConnection::connect_with(&options).await?;

    sqlx::query(OLDER_SCORERS_DDL)
        .execute(&mut connection)
        .await?;
    sqlx::query(
        "INSERT INTO public.scarlett_scorers (id, \"scorerId\", \"runId\", scorer, score, source, \"organizationId\", input, output, \"createdAt\", \"updatedAt\")
         VALUES ('legacy-scorer-1', 'sentiment', 'run-legacy', '{\"name\":\"sentiment\"}'::jsonb, 0.75, 'LIVE', 'org-legacy', '{}'::jsonb, '{}'::jsonb, now(), now())",
    )
    .execute(&mut connection)
    .await?;

    let outcome = ensure_public_schema(&mut connection).await?;
    match outcome {
        StartupSchemaOutcome::Completed { missing, .. } => {
            eprintln!("upgraded fixture completed {missing} missing tables");
        }
        other => return Err(format!("expected Completed, got {other:?}").into()),
    }

    let pool = sqlx::PgPool::connect_with(options).await?;
    let altered = super::reconcile_scarlett_tables(&pool).await?;
    assert_eq!(
        altered, 1,
        "reconcile must add the userId owner column to exactly the legacy scarlett_scorers table"
    );

    let row: (String, String, f64, Option<String>) = sqlx::query_as(
        "SELECT id, \"runId\", score, \"userId\" FROM public.scarlett_scorers WHERE id = 'legacy-scorer-1'",
    )
    .fetch_one(&mut connection)
    .await?;
    assert_eq!(row.0, "legacy-scorer-1");
    assert_eq!(row.1, "run-legacy");
    assert_eq!(row.2, 0.75);
    assert_eq!(
        row.3, None,
        "legacy row keeps NULL ownership; reconcile must not backfill"
    );

    let column: (String, String, Option<String>) = sqlx::query_as(
        "SELECT is_nullable, data_type, column_default FROM information_schema.columns
         WHERE table_schema = 'public' AND table_name = 'scarlett_scorers' AND column_name = 'userId'",
    )
    .fetch_one(&mut connection)
    .await?;
    assert_eq!(column.0, "YES", "userId owner column must be nullable");
    assert_eq!(column.1, "text", "userId owner column must be text");
    assert_eq!(column.2, None, "userId owner column must carry no default");

    let altered_second = super::reconcile_scarlett_tables(&pool).await?;
    assert_eq!(altered_second, 0, "second reconcile pass must be a no-op");

    pool.close().await;
    connection.close().await?;
    sqlx::query(&format!("DROP DATABASE {scratch}"))
        .execute(&mut admin)
        .await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires DATABASE_URL and SCARLETT_TEST_DISPOSABLE_DB=yes for a fresh disposable database"]
async fn generated_composite_tables_accept_rows_sharing_one_key_component()
-> Result<(), Box<dyn Error>> {
    let (Ok(database_url), Ok("yes")) = (
        std::env::var("DATABASE_URL"),
        std::env::var("SCARLETT_TEST_DISPOSABLE_DB").as_deref(),
    ) else {
        eprintln!("ignored: DATABASE_URL and SCARLETT_TEST_DISPOSABLE_DB=yes are required");
        return Ok(());
    };
    let (mut admin, options, scratch) = scratch_database(&database_url, "compositepk").await?;
    let pool = PgPool::connect_with(options).await?;

    ensure_collection(
        &pool,
        &scarlett_runtime::pg::scarlett_schemas::SCARLETT_FAVORITES,
    )
    .await?;
    ensure_collection(
        &pool,
        &scarlett_runtime::pg::scarlett_schemas::SCARLETT_TOOL_PROVIDER_CONNECTIONS,
    )
    .await?;

    for (table, expected) in [
        (
            "scarlett_favorites",
            vec!["userId", "entityType", "entityId"],
        ),
        (
            "scarlett_tool_provider_connections",
            vec!["authorId", "providerId", "connectionId"],
        ),
    ] {
        let constraints: i64 = sqlx::query_scalar(
            "SELECT count(*)::bigint FROM information_schema.table_constraints
             WHERE table_schema = 'public' AND table_name = $1 AND constraint_type = 'PRIMARY KEY'",
        )
        .bind(table)
        .fetch_one(&pool)
        .await?;
        assert_eq!(constraints, 1, "{table} must carry exactly one primary key");

        let key: Vec<String> = sqlx::query_scalar(
            "SELECT array_agg(k.column_name::text ORDER BY k.ordinal_position)
             FROM information_schema.table_constraints tc
             JOIN information_schema.key_column_usage k
               ON k.constraint_schema = tc.constraint_schema
              AND k.constraint_name = tc.constraint_name
             WHERE tc.table_schema = 'public' AND tc.table_name = $1
               AND tc.constraint_type = 'PRIMARY KEY'",
        )
        .bind(table)
        .fetch_one(&pool)
        .await?;
        assert_eq!(key, expected, "{table} composite key columns");
    }

    sqlx::query(
        "INSERT INTO scarlett_favorites (\"userId\", \"entityType\", \"entityId\", \"createdAt\")
         VALUES ('u1', 'skill', 'entity-a', now()), ('u1', 'skill', 'entity-b', now())",
    )
    .execute(&pool)
    .await?;
    let shared: i64 = sqlx::query_scalar(
        "SELECT count(*)::bigint FROM scarlett_favorites WHERE \"userId\" = 'u1'",
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(shared, 2, "rows sharing one key component must both land");

    let duplicate = sqlx::query(
        "INSERT INTO scarlett_favorites (\"userId\", \"entityType\", \"entityId\", \"createdAt\")
         VALUES ('u1', 'skill', 'entity-a', now())",
    )
    .execute(&pool)
    .await;
    match duplicate {
        Err(sqlx::Error::Database(db)) => assert_eq!(
            db.code().as_deref(),
            Some("23505"),
            "full duplicate composite key must be rejected"
        ),
        Err(other) => {
            return Err(format!("unexpected favorites duplicate failure: {other:?}").into());
        }
        Ok(_) => return Err("full duplicate composite key insert must fail".into()),
    }

    sqlx::query(
        "INSERT INTO scarlett_tool_provider_connections
            (\"authorId\", \"providerId\", \"connectionId\", toolkit, scope, \"createdAt\", \"updatedAt\")
         VALUES ('author-1', 'provider-1', 'conn-a', 'toolkit', 'scope', now(), now()),
                ('author-1', 'provider-1', 'conn-b', 'toolkit', 'scope', now(), now())",
    )
    .execute(&pool)
    .await?;
    let shared_connections: i64 = sqlx::query_scalar(
        "SELECT count(*)::bigint FROM scarlett_tool_provider_connections
         WHERE \"authorId\" = 'author-1' AND \"providerId\" = 'provider-1'",
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        shared_connections, 2,
        "connections sharing one key component must both land"
    );

    let duplicate_connection = sqlx::query(
        "INSERT INTO scarlett_tool_provider_connections
            (\"authorId\", \"providerId\", \"connectionId\", toolkit, scope, \"createdAt\", \"updatedAt\")
         VALUES ('author-1', 'provider-1', 'conn-a', 'toolkit', 'scope', now(), now())",
    )
    .execute(&pool)
    .await;
    match duplicate_connection {
        Err(sqlx::Error::Database(db)) => assert_eq!(
            db.code().as_deref(),
            Some("23505"),
            "full duplicate composite key must be rejected"
        ),
        Err(other) => {
            return Err(format!("unexpected connections duplicate failure: {other:?}").into());
        }
        Ok(_) => return Err("full duplicate composite key insert must fail".into()),
    }

    pool.close().await;
    sqlx::query(&format!("DROP DATABASE {scratch} WITH (FORCE)"))
        .execute(&mut admin)
        .await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires DATABASE_URL and SCARLETT_TEST_DISPOSABLE_DB=yes for a fresh disposable database"]
async fn fresh_schema_installs_flow_and_api_runs_and_upgrades_cleanly() -> Result<(), Box<dyn Error>>
{
    let Some(lab) = Lab::open("flow_api_runs").await? else {
        return Ok(());
    };
    let mut connection = lab.pool.acquire().await?;
    assert_eq!(
        ensure_public_schema(&mut *connection).await?,
        StartupSchemaOutcome::AlreadyPresent { altered: 0 }
    );
    let flow_run_exists: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM pg_tables WHERE schemaname = 'flow' AND tablename = 'run')",
    )
    .fetch_one(&mut *connection)
    .await?;
    let api_runs_exists: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM pg_tables WHERE schemaname = 'public' AND tablename = 'scarlett_api_runs')",
    )
    .fetch_one(&mut *connection)
    .await?;
    assert!(flow_run_exists);
    assert!(api_runs_exists);
    lab.finish().await?;
    Ok(())
}
