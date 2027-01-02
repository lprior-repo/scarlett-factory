use scarlett_runtime::turn::approval_park::ApprovalHub;
use sqlx::{PgConnection, PgPool};

#[derive(Debug, thiserror::Error)]
pub(in crate::units) enum GrantError {
    #[error(transparent)]
    Storage(#[from] sqlx::Error),
    #[error("controller tool grant resource scope conflict")]
    ScopeConflict,
}

impl From<GrantError> for sqlx::Error {
    fn from(error: GrantError) -> Self {
        match error {
            GrantError::Storage(error) => error,
            GrantError::ScopeConflict => sqlx::Error::Protocol(error.to_string()),
        }
    }
}

const SCHEMA: &str = include_str!("../../../../migrations/0290-tool-grants.sql");

#[derive(Debug, PartialEq, Eq)]
pub(in crate::units::factory_scarlett_api_agent_controller) struct Grant {
    pub(in crate::units::factory_scarlett_api_agent_controller) category: String,
    pub(in crate::units::factory_scarlett_api_agent_controller) tool_name: String,
}

pub(in crate::units::factory_scarlett_api_agent_controller) async fn ensure_schema(
    pool: &PgPool,
) -> Result<(), sqlx::Error> {
    sqlx::raw_sql(SCHEMA).execute(pool).await?;
    Ok(())
}

pub(in crate::units::factory_scarlett_api_agent_controller) async fn list(
    pool: &PgPool,
    resource: &str,
    thread: &str,
) -> Result<Vec<Grant>, sqlx::Error> {
    list_on(pool, resource, thread).await
}

async fn list_on<'a>(
    executor: impl sqlx::PgExecutor<'a>,
    resource: &str,
    thread: &str,
) -> Result<Vec<Grant>, sqlx::Error> {
    sqlx::query_as::<_, (String, String)>(
        r#"SELECT grants.category, grants.tool_name
        FROM controller_thread_category_grants grants
        JOIN scarlett_threads threads ON threads.id = grants.thread_id
        WHERE grants.thread_id = $1 AND grants.resource_id = $2 AND threads."resourceId" = $2
        ORDER BY grants.category"#,
    )
    .bind(thread)
    .bind(resource)
    .fetch_all(executor)
    .await
    .map(|rows| {
        rows.into_iter()
            .map(|(category, tool_name)| Grant {
                category,
                tool_name,
            })
            .collect()
    })
}

pub(in crate::units::factory_scarlett_api_agent_controller) async fn save(
    pool: &PgPool,
    resource: &str,
    thread: &str,
    category: &str,
    tool: &str,
) -> Result<(), GrantError> {
    let mut transaction = pool.begin().await?;
    lock(&mut *transaction, thread).await?;
    let affected = sqlx::query(
        r#"INSERT INTO controller_thread_category_grants (thread_id, resource_id, category, tool_name)
        SELECT threads.id, threads."resourceId", $3, $4 FROM scarlett_threads threads
        WHERE threads.id = $1 AND threads."resourceId" = $2
        ON CONFLICT (thread_id, category) DO UPDATE SET
            tool_name = EXCLUDED.tool_name,
            granted_at = now()
        WHERE controller_thread_category_grants.resource_id = EXCLUDED.resource_id"#,
    )
    .bind(thread)
    .bind(resource)
    .bind(category)
    .bind(tool)
    .execute(&mut *transaction)
    .await?
    .rows_affected();
    if affected != 1 {
        return Err(GrantError::ScopeConflict);
    }
    transaction.commit().await?;
    Ok(())
}

async fn lock<'a>(executor: impl sqlx::PgExecutor<'a>, thread: &str) -> Result<(), sqlx::Error> {
    sqlx::query_scalar::<_, String>("SELECT id FROM scarlett_threads WHERE id = $1 FOR UPDATE")
        .bind(thread)
        .fetch_one(executor)
        .await?;
    Ok(())
}

pub(in crate::units) async fn delete_for_transfer(
    transaction: &mut PgConnection,
    resource: &str,
    thread: &str,
) -> Result<u64, sqlx::Error> {
    lock(&mut *transaction, thread).await?;
    Ok(sqlx::query(
        "DELETE FROM controller_thread_category_grants WHERE resource_id = $1 AND thread_id = $2",
    )
    .bind(resource)
    .bind(thread)
    .execute(&mut *transaction)
    .await?
    .rows_affected())
}

async fn revoke_on<'a>(
    executor: impl sqlx::PgExecutor<'a>,
    resource: &str,
    thread: &str,
    category: &str,
) -> Result<Option<String>, sqlx::Error> {
    sqlx::query_scalar::<_, String>(
        r#"DELETE FROM controller_thread_category_grants grants
        USING scarlett_threads threads
        WHERE grants.thread_id = threads.id AND grants.thread_id = $1
            AND grants.resource_id = $2 AND threads."resourceId" = $2
            AND grants.category = $3
        RETURNING grants.tool_name"#,
    )
    .bind(thread)
    .bind(resource)
    .bind(category)
    .fetch_optional(executor)
    .await
}

pub(in crate::units::factory_scarlett_api_agent_controller) async fn revoke_live(
    pool: &PgPool,
    hub: Option<&ApprovalHub>,
    resource: &str,
    thread: &str,
    category: &str,
) -> Result<bool, sqlx::Error> {
    let mut transaction = pool.begin().await?;
    #[cfg(test)]
    if let Ok(hook) = RESTORE_HOOK.try_with(std::sync::Arc::clone) {
        hook.revoke_started.notify_one();
    }
    lock(&mut *transaction, thread).await?;
    let saved = revoke_on(&mut *transaction, resource, thread, category)
        .await?
        .is_some();
    let live = match hub {
        Some(hub) => remove_live(hub, thread, category)
            .map_err(|error| sqlx::Error::Protocol(error.to_string()))?,
        None => false,
    };
    transaction.commit().await?;
    Ok(saved || live)
}

pub(in crate::units::factory_scarlett_api_agent_controller) async fn restore(
    pool: &PgPool,
    hub: &ApprovalHub,
    resource: &str,
    thread: &str,
) -> Result<(), sqlx::Error> {
    let mut transaction = pool.begin().await?;
    lock(&mut *transaction, thread).await?;
    let grants = list_on(&mut *transaction, resource, thread).await?;
    #[cfg(test)]
    if let Ok(hook) = RESTORE_HOOK.try_with(std::sync::Arc::clone) {
        hook.snapshot.notify_one();
        hook.resume.notified().await;
    }
    hub.with_state(|state| {
        for grant in grants {
            state.grant_category(&grant.tool_name, thread);
        }
    })
    .map_err(|error| sqlx::Error::Protocol(error.to_string()))?;
    transaction.commit().await?;
    Ok(())
}

#[cfg(test)]
pub(super) struct RestoreHook {
    pub(super) snapshot: tokio::sync::Notify,
    pub(super) resume: tokio::sync::Notify,
    pub(super) revoke_started: tokio::sync::Notify,
}

#[cfg(test)]
tokio::task_local! {
    pub(super) static RESTORE_HOOK: std::sync::Arc<RestoreHook>;
}

pub(in crate::units::factory_scarlett_api_agent_controller) fn remove_live(
    hub: &ApprovalHub,
    thread: &str,
    category: &str,
) -> Result<bool, String> {
    hub.with_state(|state| {
        let tools = state
            .always_allowed()
            .iter()
            .filter(|(_, scope)| scope.as_deref() == Some(thread))
            .filter(|(tool, _)| super::tool_permissions::category(tool) == Some(category))
            .map(|(tool, _)| tool.clone())
            .collect::<Vec<_>>();
        tools.into_iter().fold(false, |removed, tool| {
            state.remove_grant(&tool, thread) || removed
        })
    })
    .map_err(|error| error.to_string())
}

pub(in crate::units::factory_scarlett_api_agent_controller) async fn persist_approval(
    pool: &PgPool,
    resource: &str,
    thread: &str,
    tool: &str,
    always: bool,
) -> Result<bool, GrantError> {
    let Some(category) = super::tool_permissions::category(tool) else {
        return Ok(false);
    };
    if always {
        save(pool, resource, thread, category, tool).await?;
    }
    Ok(true)
}
