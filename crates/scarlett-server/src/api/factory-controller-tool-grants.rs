use scarlett_runtime::turn::approval_park::ApprovalHub;
use sqlx::PgPool;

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
    sqlx::query_as::<_, (String, String)>(
        r#"SELECT grants.category, grants.tool_name
        FROM controller_thread_category_grants grants
        JOIN scarlett_threads threads ON threads.id = grants.thread_id
        WHERE grants.thread_id = $1 AND grants.resource_id = $2 AND threads."resourceId" = $2
        ORDER BY grants.category"#,
    )
    .bind(thread)
    .bind(resource)
    .fetch_all(pool)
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
) -> Result<(), sqlx::Error> {
    sqlx::query(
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
    .execute(pool)
    .await?;
    Ok(())
}

pub(in crate::units::factory_scarlett_api_agent_controller) async fn revoke(
    pool: &PgPool,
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
    .fetch_optional(pool)
    .await
}

pub(in crate::units::factory_scarlett_api_agent_controller) async fn restore(
    pool: &PgPool,
    hub: &ApprovalHub,
    resource: &str,
    thread: &str,
) -> Result<(), sqlx::Error> {
    let grants = list(pool, resource, thread).await?;
    hub.with_state(|state| {
        for grant in grants {
            state.grant_category(&grant.tool_name, thread);
        }
    })
    .map_err(|error| sqlx::Error::Protocol(error.to_string()))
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
) -> Result<bool, sqlx::Error> {
    let Some(category) = super::tool_permissions::category(tool) else {
        return Ok(false);
    };
    if always {
        save(pool, resource, thread, category, tool).await?;
    }
    Ok(true)
}
