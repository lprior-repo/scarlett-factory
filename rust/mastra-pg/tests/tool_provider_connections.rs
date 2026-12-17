use std::{error::Error, net::IpAddr, str::FromStr};

use mastra_pg::tool_provider_connections::{
    ToolProviderConnectionKey, delete_tool_provider_connection,
};
use sqlx::{PgPool, postgres::{PgConnectOptions, PgPoolOptions}};

const SCHEMA: &str = include_str!("../../parity/whole-schema-mastra.sql");
const CONNECTION_TABLE: &str =
    "CREATE TABLE IF NOT EXISTS public.mastra_tool_provider_connections";

type TestResult = Result<(), Box<dyn Error>>;

async fn insert_connection(
    pool: &PgPool,
    author_id: &str,
    provider_id: &str,
    connection_id: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO mastra_tool_provider_connections
             (\"authorId\", \"providerId\", \"connectionId\", toolkit, scope, \"createdAt\", \"updatedAt\")
         VALUES ($1, $2, $3, 'fixture-toolkit', 'per-author', now(), now())",
    )
    .bind(author_id)
    .bind(provider_id)
    .bind(connection_id)
    .execute(pool)
    .await?;
    Ok(())
}

async fn persisted(
    pool: &PgPool,
    author_id: &str,
    provider_id: &str,
    connection_id: &str,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT EXISTS (
             SELECT 1 FROM mastra_tool_provider_connections
             WHERE \"authorId\" = $1 AND \"providerId\" = $2 AND \"connectionId\" = $3
         )",
    )
    .bind(author_id)
    .bind(provider_id)
    .bind(connection_id)
    .fetch_one(pool)
    .await
}

async fn replay(pool: &PgPool) -> TestResult {
    let (_, rest) = SCHEMA
        .split_once(CONNECTION_TABLE)
        .ok_or("missing Mastra tool-provider connections table")?;
    let (columns, _) = rest
        .split_once(';')
        .ok_or("unterminated Mastra tool-provider connections table")?;
    sqlx::query(&format!("CREATE TABLE mastra_tool_provider_connections{columns}"))
        .execute(pool)
        .await?;

    insert_connection(pool, "owner-a", "provider-a", "connection-a").await?;
    insert_connection(pool, "owner-b", "provider-a", "connection-a").await?;
    insert_connection(pool, "owner-a", "provider-b", "connection-a").await?;

    assert!(delete_tool_provider_connection(
        pool,
        ToolProviderConnectionKey {
            author_id: "owner-a",
            provider_id: "provider-a",
            connection_id: "connection-a",
        },
    )
    .await?);
    assert!(!persisted(pool, "owner-a", "provider-a", "connection-a").await?);
    assert!(persisted(pool, "owner-b", "provider-a", "connection-a").await?);
    assert!(persisted(pool, "owner-a", "provider-b", "connection-a").await?);
    assert!(!delete_tool_provider_connection(
        pool,
        ToolProviderConnectionKey {
            author_id: "owner-a",
            provider_id: "provider-a",
            connection_id: "connection-a",
        },
    )
    .await?);
    Ok(())
}

#[tokio::test]
#[ignore = "requires a disposable local PostgreSQL database"]
async fn tool_provider_connection_delete_is_scoped_to_owner_and_provider() -> TestResult {
    let options = PgConnectOptions::from_str(&std::env::var("SCARLETT_PG_TEST_URL")?)?;
    let host = options.get_host();
    if std::env::var("SCARLETT_PARITY_DISPOSABLE_DB").as_deref() != Ok("yes")
        || !(host == "localhost" || host.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback()))
    {
        return Err("tool-provider connection replay requires a disposable local PostgreSQL database".into());
    }
    let schema = format!("mastra_tool_provider_connections_{}", std::process::id());
    let admin = PgPool::connect_with(options.clone()).await?;
    sqlx::query(&format!("CREATE SCHEMA {schema}"))
        .execute(&admin)
        .await?;
    let result = match PgPoolOptions::new()
        .max_connections(1)
        .connect_with(options.options([("search_path", schema.as_str())]))
        .await
    {
        Ok(pool) => {
            let result = replay(&pool).await;
            pool.close().await;
            result
        }
        Err(error) => Err(error.into()),
    };
    let cleanup = sqlx::query(&format!("DROP SCHEMA {schema} CASCADE"))
        .execute(&admin)
        .await;
    admin.close().await;
    result?;
    cleanup?;
    Ok(())
}
