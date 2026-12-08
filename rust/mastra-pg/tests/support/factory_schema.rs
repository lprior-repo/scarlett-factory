//! The Factory dispatch tables in a fresh schema of the disposable PostgreSQL test server.

use std::error::Error;

use sqlx::{PgPool, postgres::PgPoolOptions};

pub const DDL: &str = "
CREATE TABLE factory_deferred_decisions (
    id uuid NOT NULL PRIMARY KEY,
    org_id text NOT NULL,
    factory_project_id text NOT NULL,
    evaluation_id text NOT NULL,
    work_item_id text,
    source_key text,
    idempotency_key text NOT NULL,
    causal_chain jsonb NOT NULL,
    actor jsonb,
    decision jsonb NOT NULL,
    status text NOT NULL,
    attempts integer NOT NULL,
    delivery_generation integer DEFAULT 0 NOT NULL,
    failure_occurrence integer DEFAULT 0 NOT NULL,
    available_at timestamp with time zone NOT NULL,
    lease_owner text,
    lease_expires_at timestamp with time zone,
    last_error text,
    failure_code text,
    approved_at timestamp with time zone,
    approved_by text,
    completed_at timestamp with time zone,
    created_at timestamp with time zone NOT NULL,
    updated_at timestamp with time zone NOT NULL
);
CREATE TABLE factory_pending_starts (
    id uuid NOT NULL PRIMARY KEY,
    org_id text NOT NULL,
    factory_project_id text NOT NULL,
    binding_id text NOT NULL,
    kickoff_key text NOT NULL,
    message text,
    status text NOT NULL,
    attempts integer NOT NULL,
    available_at timestamp with time zone NOT NULL,
    lease_owner text,
    lease_expires_at timestamp with time zone,
    created_at timestamp with time zone NOT NULL,
    updated_at timestamp with time zone NOT NULL
);
";

/// Connects to the test server in a fresh schema, or returns `None` with the skip reason.
pub async fn fresh_factory_pool(label: &str) -> Result<Option<(PgPool, String)>, Box<dyn Error>> {
    let Ok(url) = std::env::var("SCARLETT_PG_TEST_URL") else {
        eprintln!("skipping {label}: SCARLETT_PG_TEST_URL is not set");
        return Ok(None);
    };
    let schema = format!("dispatch_{}", label.replace('-', "_"));
    let admin = PgPool::connect(&url).await?;
    sqlx::query(&format!("DROP SCHEMA IF EXISTS {schema} CASCADE"))
        .execute(&admin)
        .await?;
    sqlx::query(&format!("CREATE SCHEMA {schema}"))
        .execute(&admin)
        .await?;
    admin.close().await;

    let search_path = schema.clone();
    let pool = PgPoolOptions::new()
        .max_connections(2)
        .after_connect(move |conn, _meta| {
            let search_path = search_path.clone();
            Box::pin(async move {
                sqlx::query(&format!("SET search_path TO {search_path}"))
                    .execute(&mut *conn)
                    .await?;
                Ok(())
            })
        })
        .connect(&url)
        .await?;
    sqlx::raw_sql(DDL).execute(&pool).await?;
    Ok(Some((pool, schema)))
}

pub async fn drop_factory_schema(pool: PgPool, schema: &str) -> Result<(), Box<dyn Error>> {
    pool.close().await;
    let url = std::env::var("SCARLETT_PG_TEST_URL")?;
    let admin = PgPool::connect(&url).await?;
    sqlx::query(&format!("DROP SCHEMA {schema} CASCADE"))
        .execute(&admin)
        .await?;
    admin.close().await;
    Ok(())
}
