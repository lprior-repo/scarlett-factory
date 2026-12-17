use sqlx::PgPool;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ToolProviderConnectionKey<'a> {
    pub author_id: &'a str,
    pub provider_id: &'a str,
    pub toolkit: Option<&'a str>,
    pub connection_id: &'a str,
}

pub async fn delete_tool_provider_connection(
    pool: &PgPool,
    key: ToolProviderConnectionKey<'_>,
) -> Result<bool, sqlx::Error> {
    let result = sqlx::query(
        "DELETE FROM public.mastra_tool_provider_connections
         WHERE \"authorId\" = $1 AND \"providerId\" = $2 AND \"connectionId\" = $3
           AND ($4::text IS NULL OR toolkit = $4)",
    )
    .bind(key.author_id)
    .bind(key.provider_id)
    .bind(key.connection_id)
    .bind(key.toolkit)
    .execute(pool)
    .await?;
    Ok(result.rows_affected() == 1)
}