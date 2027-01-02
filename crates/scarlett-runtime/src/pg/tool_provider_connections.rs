use sqlx::PgPool;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ToolProviderConnectionKey<'a> {
    pub author_id: &'a str,
    pub org_id: &'a str,
    pub project_id: uuid::Uuid,
    pub provider_id: &'a str,
    pub toolkit: Option<&'a str>,
    pub connection_id: &'a str,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Disconnection {
    Deleted,
    NotFound,
    Pinned(i64),
}

pub async fn pin_count(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    connection_id: &str,
    org_id: &str,
    project_id: uuid::Uuid,
) -> Result<i64, sqlx::Error> {
    let pinned: i64 = sqlx::query_scalar(
        r#"SELECT count(*)
           FROM scarlett_agents a
           LEFT JOIN LATERAL (
               SELECT v."toolProviders" AS config
               FROM scarlett_agent_versions v
               WHERE v.org_id = $2 AND v.project_id = $3 AND (v."agentId" = a.id OR v.id = a."activeVersionId")
               ORDER BY (v.id = a."activeVersionId") DESC NULLS LAST, v."versionNumber" DESC
               LIMIT 1
           ) resolved ON TRUE
           WHERE a.org_id = $2 AND a.project_id = $3 AND EXISTS (
               SELECT 1
               FROM (
                   SELECT value AS config
                   FROM jsonb_each(
                       CASE WHEN jsonb_typeof(resolved.config) = 'object'
                            THEN resolved.config ELSE '{}'::jsonb END
                   )
                   UNION ALL
                   SELECT value AS config
                   FROM jsonb_array_elements(
                       CASE WHEN jsonb_typeof(resolved.config) = 'array'
                            THEN resolved.config ELSE '[]'::jsonb END
                   )
               ) provider
               CROSS JOIN LATERAL (
                   SELECT value AS connections
                   FROM jsonb_each(
                       CASE WHEN jsonb_typeof(provider.config -> 'connections') = 'object'
                            THEN provider.config -> 'connections' ELSE '{}'::jsonb END
                   )
                   UNION ALL
                   SELECT value AS connections
                   FROM jsonb_array_elements(
                       CASE WHEN jsonb_typeof(provider.config -> 'connections') = 'array'
                            THEN provider.config -> 'connections' ELSE '[]'::jsonb END
                   )
               ) slot
               CROSS JOIN LATERAL jsonb_array_elements(
                   CASE WHEN jsonb_typeof(slot.connections) = 'array'
                        THEN slot.connections ELSE '[]'::jsonb END
               ) AS connection(value)
               WHERE jsonb_typeof(connection.value -> 'connectionId') = 'string'
                 AND connection.value ->> 'connectionId' = $1
           )"#,
    )
    .bind(connection_id)
    .bind(org_id)
    .bind(project_id)
    .fetch_one(&mut **tx)
    .await?;
    Ok(pinned)
}

pub async fn delete_tool_provider_connection_gated(
    pool: &PgPool,
    key: ToolProviderConnectionKey<'_>,
    force: bool,
) -> Result<Disconnection, sqlx::Error> {
    let mut tx = pool.begin().await?;
    let matched = sqlx::query(
        "SELECT toolkit FROM public.scarlett_tool_provider_connections
         WHERE \"authorId\" = $1 AND \"providerId\" = $2 AND \"connectionId\" = $3
           AND ($4::text IS NULL OR toolkit = $4) AND org_id = $5 AND project_id = $6
         FOR UPDATE",
    )
    .bind(key.author_id)
    .bind(key.provider_id)
    .bind(key.connection_id)
    .bind(key.toolkit)
    .bind(key.org_id)
    .bind(key.project_id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(_) = matched else {
        tx.rollback().await?;
        return Ok(Disconnection::NotFound);
    };
    if !force {
        let pinned = pin_count(&mut tx, key.connection_id, key.org_id, key.project_id).await?;
        if pinned > 0 {
            tx.rollback().await?;
            return Ok(Disconnection::Pinned(pinned));
        }
    }
    let deleted = sqlx::query(
        "DELETE FROM public.scarlett_tool_provider_connections
         WHERE \"authorId\" = $1 AND \"providerId\" = $2 AND \"connectionId\" = $3
           AND ($4::text IS NULL OR toolkit = $4) AND org_id = $5 AND project_id = $6",
    )
    .bind(key.author_id)
    .bind(key.provider_id)
    .bind(key.connection_id)
    .bind(key.toolkit)
    .bind(key.org_id)
    .bind(key.project_id)
    .execute(&mut *tx)
    .await?
    .rows_affected();
    if deleted != 1 {
        tx.rollback().await?;
        return Ok(Disconnection::NotFound);
    }
    tx.commit().await?;
    Ok(Disconnection::Deleted)
}
