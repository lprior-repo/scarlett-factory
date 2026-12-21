use std::{
    error::Error,
    io,
    sync::atomic::{AtomicU64, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

use sqlx::{PgPool, postgres::PgPoolOptions};

static NEXT_SCHEMA: AtomicU64 = AtomicU64::new(0);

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
    claim_generation bigint NOT NULL DEFAULT 0,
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
    claim_generation bigint NOT NULL DEFAULT 0,
    available_at timestamp with time zone NOT NULL,
    lease_owner text,
    lease_expires_at timestamp with time zone,
    created_at timestamp with time zone NOT NULL,
    updated_at timestamp with time zone NOT NULL
);
";

pub fn disposable_test_url() -> Result<String, Box<dyn Error>> {
    if std::env::var("SCARLETT_PARITY_DISPOSABLE_DB").as_deref() != Ok("yes") {
        return Err(io::Error::other(
            "SCARLETT_PARITY_DISPOSABLE_DB=yes is required to run PostgreSQL dispatch tests",
        )
        .into());
    }
    let url = std::env::var("SCARLETT_PG_TEST_URL").map_err(|_| {
        io::Error::other(
            "SCARLETT_PG_TEST_URL must point to a disposable local PostgreSQL database",
        )
    })?;
    let options = url.parse::<sqlx::postgres::PgConnectOptions>()?;
    if !matches!(options.get_host(), "localhost" | "127.0.0.1" | "::1") {
        return Err(io::Error::other("PostgreSQL dispatch tests require a loopback URL").into());
    }
    Ok(url)
}

async fn report_setup_failure(url: &str, schema: &str, failure: sqlx::Error) -> Box<dyn Error> {
    let cleanup = async {
        let admin = PgPool::connect(url).await?;
        let outcome = sqlx::query(&format!("DROP SCHEMA {schema} CASCADE"))
            .execute(&admin)
            .await
            .map(|_| ());
        admin.close().await;
        outcome
    }
    .await;
    match cleanup {
        Ok(()) => Box::new(failure),
        Err(cleanup_error) => Box::new(io::Error::other(format!(
            "{failure}; failed to clean up isolated schema: {cleanup_error}"
        ))),
    }
}

pub async fn fresh_factory_pool(label: &str) -> Result<(PgPool, String), Box<dyn Error>> {
    let url = disposable_test_url()?;
    let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
    let label: String = label
        .chars()
        .filter(|character| character.is_ascii_alphanumeric() || *character == '_')
        .take(5)
        .collect();
    let label = if label.is_empty() { "test" } else { &label };
    let schema = format!(
        "d_{label}_{}_{now}_{}",
        std::process::id(),
        NEXT_SCHEMA.fetch_add(1, Ordering::Relaxed)
    );
    let admin = PgPool::connect(&url).await?;
    sqlx::query(&format!("CREATE SCHEMA {schema}"))
        .execute(&admin)
        .await?;
    admin.close().await;

    let search_path = schema.clone();
    let pool = match PgPoolOptions::new()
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
        .await
    {
        Ok(pool) => pool,
        Err(error) => return Err(report_setup_failure(&url, &schema, error).await),
    };
    if let Err(error) = sqlx::raw_sql(DDL).execute(&pool).await {
        pool.close().await;
        return Err(report_setup_failure(&url, &schema, error).await);
    }
    Ok((pool, schema))
}

pub async fn drop_factory_schema(pool: PgPool, schema: &str) -> Result<(), Box<dyn Error>> {
    pool.close().await;
    if schema.len() > 63
        || !schema.starts_with("d_")
        || schema.is_empty()
        || !schema
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || character == '_')
    {
        return Err(io::Error::other("invalid isolated PostgreSQL schema name").into());
    }
    let url = disposable_test_url()?;
    let admin = PgPool::connect(&url).await?;
    sqlx::query(&format!("DROP SCHEMA {schema} CASCADE"))
        .execute(&admin)
        .await?;
    admin.close().await;
    Ok(())
}
