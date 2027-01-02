use scarlett_runtime::pg::tool_provider_connections::{
    Disconnection, ToolProviderConnectionKey, delete_tool_provider_connection_gated,
};
use sqlx::PgPool;
use std::error::Error;

#[path = "support/mod.rs"]
mod support;

const SCHEMA: &str = include_str!("../../../../migrations/whole-schema-scarlett.sql");
const CONNECTION_TABLE: &str =
    "CREATE TABLE IF NOT EXISTS public.scarlett_tool_provider_connections";

type TestResult = Result<(), Box<dyn Error>>;

async fn insert_connection(
    pool: &PgPool,
    author_id: &str,
    provider_id: &str,
    connection_id: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO scarlett_tool_provider_connections
             (\"authorId\", \"providerId\", \"connectionId\", toolkit, scope, org_id, project_id, \"createdAt\", \"updatedAt\")
         VALUES ($1, $2, $3, 'fixture-toolkit', 'per-author', 'local', '00000000-0000-4000-8000-000000000001', now(), now())",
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
    toolkit: &str,
    connection_id: &str,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT EXISTS (
             SELECT 1 FROM scarlett_tool_provider_connections
             WHERE \"authorId\" = $1 AND \"providerId\" = $2 AND toolkit = $3 AND \"connectionId\" = $4
         )",
    )
    .bind(author_id)
    .bind(provider_id)
    .bind(toolkit)
    .bind(connection_id)
    .fetch_one(pool)
    .await
}

#[tokio::test]
#[ignore = "requires disposable local PostgreSQL"]
async fn tool_provider_connection_delete_is_scoped_to_owner_provider_and_toolkit() -> TestResult {
    let (_, rest) = SCHEMA
        .split_once(CONNECTION_TABLE)
        .ok_or("missing connection table")?;
    let (columns, _) = rest
        .split_once(';')
        .ok_or("unterminated connection table")?;
    support::with_scratch_database(&format!("{CONNECTION_TABLE}{columns}; ALTER TABLE scarlett_tool_provider_connections ADD COLUMN org_id text, ADD COLUMN project_id uuid"), |pool| async move {
        for (author, provider) in [
            ("owner-a", "provider-a"),
            ("owner-b", "provider-a"),
            ("owner-a", "provider-b"),
        ] {
            insert_connection(&pool, author, provider, "connection-a").await?;
        }
        let key = ToolProviderConnectionKey {
            author_id: "owner-a",
            org_id: "local",
            project_id: uuid::Uuid::parse_str("00000000-0000-4000-8000-000000000001")?,
            provider_id: "provider-a",
            toolkit: Some("fixture-toolkit"),
            connection_id: "connection-a",
        };
        let wrong = ToolProviderConnectionKey {
            toolkit: Some("wrong-toolkit"),
            ..key
        };
        assert_eq!(
            delete_tool_provider_connection_gated(&pool, wrong, true).await?,
            Disconnection::NotFound
        );
        assert_eq!(
            delete_tool_provider_connection_gated(&pool, key, true).await?,
            Disconnection::Deleted
        );
        assert_eq!(
            delete_tool_provider_connection_gated(&pool, key, true).await?,
            Disconnection::NotFound
        );
        for (author, provider, expected) in [
            ("owner-a", "provider-a", false),
            ("owner-b", "provider-a", true),
            ("owner-a", "provider-b", true),
        ] {
            assert_eq!(
                persisted(&pool, author, provider, "fixture-toolkit", "connection-a").await?,
                expected
            );
        }
        Ok(())
    })
    .await
}
