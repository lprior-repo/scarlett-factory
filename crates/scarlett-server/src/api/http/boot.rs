use std::error::Error;

use sqlx::PgPool;

#[derive(Debug, thiserror::Error)]
#[error(transparent)]
pub(crate) struct BootError(#[from] Box<dyn Error + Send + Sync>);

fn boot_error<E>(error: E) -> BootError
where
    E: Into<Box<dyn Error + Send + Sync>>,
{
    BootError(error.into())
}

pub(crate) async fn initialize(pool: &PgPool) -> Result<(), BootError> {
    crate::units::custom_provider_readiness::ensure_schema(pool)
        .await
        .map_err(boot_error)?;
    crate::units::model_credential_readiness::ensure_schema(pool)
        .await
        .map_err(boot_error)?;
    crate::units::model_preferences::ensure_schema(pool)
        .await
        .map_err(boot_error)?;
    crate::units::web_voice::ensure_schema(pool)
        .await
        .map_err(boot_error)?;
    crate::units::status_voice::ensure_schema(pool)
        .await
        .map_err(boot_error)?;
    crate::units::intake_init::ensure_schema(pool)
        .await
        .map_err(boot_error)?;
    crate::units::datasets::ensure_schema(pool)
        .await
        .map_err(boot_error)?;
    crate::units::stored_resources::ensure_schema(pool)
        .await
        .map_err(boot_error)?;
    #[cfg(target_os = "linux")]
    crate::units::router::ensure_github_project_schema(pool)
        .await
        .map_err(boot_error)?;
    crate::units::gitlab::ensure_action_schema(pool)
        .await
        .map_err(boot_error)?;
    scarlett_runtime::pg::workflow_schema::initialize_public_workflow_schema(pool)
        .await
        .map_err(boot_error)?;
    scarlett_runtime::pg::workflow_schema::ensure_state_base_index_in(pool, "public")
        .await
        .map_err(boot_error)?;
    crate::units::intake_sources::run_boot_source_migrations(pool).await;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use replay_db_rs::{ReplayDb, ToolPaths};
    use std::error::Error;

    const CATALOG_TABLES: &[&str] = &[
        #[cfg(target_os = "linux")]
        "scarlett_session_pull_receipts",
        "scarlett_gitlab_action_receipts",
        "scarlett_gitlab_pipeline_deliveries",
        "scarlett_gitlab_pipeline_states",
        "custom_providers",
        "user_custom_providers",
        "model_provider_credentials",
        "oauth_login_sessions",
        "user_default_models",
        "voice_settings",
        "voice_live_mint_quota",
        "voice_live_mint_quota_slots",
        "source_control_installations",
        "intake_source_subscriptions",
        "intake_org_settings",
        "intake_data_migrations",
        "scarlett_datasets",
        "scarlett_dataset_items",
        "scarlett_dataset_versions",
        "scarlett_experiments",
        "scarlett_experiment_results",
        "scarlett_experiment_scorer_jobs",
        "scarlett_dataset_run_jobs",
        "scarlett_agents",
        "scarlett_agent_versions",
        "scarlett_favorites",
        "scarlett_mcp_clients",
        "scarlett_mcp_client_versions",
        "scarlett_workspaces",
        "scarlett_workspace_versions",
        "scarlett_skills",
        "scarlett_skill_versions",
        "scarlett_skill_blobs",
        "scarlett_scorer_definitions",
        "scarlett_workflow_definitions",
        "scarlett_scorer_definition_versions",
    ];

    #[tokio::test]
    async fn startup_upgrades_run_definitions_to_store_models()
    -> Result<(), Box<dyn Error + Send + Sync>> {
        let db = ReplayDb::start(ToolPaths::from_path()?).await?;
        let pool = PgPool::connect(&db.url()).await?;
        let mut connection = pool.acquire().await?;
        crate::fresh_schema::ensure_public_schema(&mut connection).await?;
        sqlx::query("ALTER TABLE public.scarlett_api_run_definitions DROP COLUMN IF EXISTS models")
            .execute(&mut *connection)
            .await?;
        crate::fresh_schema::ensure_public_schema(&mut connection).await?;
        let (data_type, nullable, default): (String, String, Option<String>) = sqlx::query_as(
            "SELECT data_type, is_nullable, column_default FROM information_schema.columns
             WHERE table_schema = 'public' AND table_name = 'scarlett_api_run_definitions'
               AND column_name = 'models'",
        )
        .fetch_one(&mut *connection)
        .await?;
        assert_eq!(data_type, "jsonb");
        assert_eq!(nullable, "NO");
        assert_eq!(default.as_deref(), Some("'[]'::jsonb"));
        Ok(())
    }

    #[tokio::test]
    async fn startup_catalog_installs_application_schemas()
    -> Result<(), Box<dyn Error + Send + Sync>> {
        let db = ReplayDb::start(ToolPaths::from_path()?).await?;
        let pool = sqlx::PgPool::connect(&db.url()).await?;
        crate::fresh_schema::ensure_public_schema(&mut *pool.acquire().await?).await?;
        for table in CATALOG_TABLES {
            sqlx::query(&format!("DROP TABLE IF EXISTS {table} CASCADE"))
                .execute(&pool)
                .await?;
        }

        initialize(&pool).await?;
        let mut tables: Vec<String> = sqlx::query_scalar(
            "SELECT tablename FROM pg_tables WHERE schemaname = 'public' AND tablename = ANY($1)",
        )
        .bind(CATALOG_TABLES)
        .fetch_all(&pool)
        .await?;
        tables.sort();
        let mut expected: Vec<String> = CATALOG_TABLES
            .iter()
            .map(|table| (*table).to_owned())
            .collect();
        expected.sort();
        assert_eq!(tables, expected);

        initialize(&pool).await?;
        let engine_events_exists: bool = sqlx::query_scalar(
            "SELECT to_regclass('public.scarlett_workflow_engine_events') IS NOT NULL",
        )
        .fetch_one(&pool)
        .await?;
        assert!(engine_events_exists);
        Ok(())
    }
}
