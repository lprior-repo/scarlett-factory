use sqlx::PgPool;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ToolProviderConnectionKey<'a> {
    pub author_id: &'a str,
    pub provider_id: &'a str,
    pub toolkit: &'a str,
    pub connection_id: &'a str,
}

pub async fn delete_tool_provider_connection(
    pool: &PgPool,
    key: ToolProviderConnectionKey<'_>,
) -> Result<bool, sqlx::Error> {
    let result = sqlx::query(
        "DELETE FROM mastra_tool_provider_connections
         WHERE \"authorId\" = $1 AND \"providerId\" = $2 AND toolkit = $3 AND \"connectionId\" = $4",
    )
    .bind(key.author_id)
    .bind(key.provider_id)
    .bind(key.toolkit)
    .bind(key.connection_id)
    .execute(pool)
    .await?;
    Ok(result.rows_affected() == 1)
}