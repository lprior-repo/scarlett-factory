use std::{
    error::Error,
    future::Future,
    io,
    str::FromStr,
    sync::atomic::{AtomicU64, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

use sqlx::{Connection, PgConnection, PgPool, postgres::PgConnectOptions, postgres::PgPoolOptions};

#[allow(dead_code)]
pub mod factory_schema;
pub mod fixtures;

pub const MEMORY_THREADS_SCHEMA: &str = concat!(
    include_str!("../fixtures/memory_threads_ddl.sql"),
    include_str!("../../../../../migrations/scarlett-message-content-decoder.sql"),
);

/// The scarlett_thread_state table shape delete_thread sweeps, matching the
/// production CREATE TABLE in thread_state.rs.
pub const THREAD_STATE_DDL: &str = r#"
CREATE TABLE public.scarlett_thread_state (
    "threadId" text NOT NULL,
    "type" text NOT NULL,
    "value" jsonb,
    "createdAt" timestamp without time zone NOT NULL,
    "createdAtZ" timestamp with time zone,
    "updatedAt" timestamp without time zone NOT NULL,
    "updatedAtZ" timestamp with time zone,
    PRIMARY KEY ("threadId", "type")
);
"#;

pub fn lab_url(database: &str) -> Result<String, Box<dyn Error>> {
    let port = match std::env::var("SCARLETT_TEST_PG_PORT") {
        Ok(port) => port.parse::<u16>()?,
        Err(std::env::VarError::NotPresent) => 54339,
        Err(error) => return Err(error.into()),
    };
    let port = std::num::NonZeroU16::new(port)
        .ok_or_else(|| io::Error::other("SCARLETT_TEST_PG_PORT must be a non-zero u16"))?;
    if database.is_empty()
        || !database
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_')
    {
        return Err(
            io::Error::other("PostgreSQL test database name must be a simple identifier").into(),
        );
    }
    Ok(format!(
        "postgres://factory:factory@127.0.0.1:{port}/{database}"
    ))
}

fn pg_test_url() -> Result<String, Box<dyn Error>> {
    lab_url("postgres")
}

pub fn require_disposable_lab(database_url: &str) -> Result<(), Box<dyn Error>> {
    if std::env::var("SCARLETT_PG_WORKFLOW_DISPOSABLE_DB").as_deref() != Ok("yes")
        || std::env::var("SCARLETT_PG_WORKFLOW_TEST_URL").as_deref() != Ok(database_url)
    {
        return Err(
            io::Error::other("pg tests require the disposable PostgreSQL lab").into(),
        );
    }
    Ok(())
}

static NEXT_SCRATCH: AtomicU64 = AtomicU64::new(0);

#[allow(dead_code)]
pub async fn pool() -> Result<PgPool, Box<dyn Error>> {
    let database_url = lab_url("scarlett_pg_workflow_test")?;
    require_disposable_lab(&database_url)?;
    let pool = PgPoolOptions::new()
        .max_connections(4)
        .connect(&database_url)
        .await?;
    scarlett_runtime::pg::workflow_schema::initialize_workflow_schema_in(&pool, "public").await?;
    Ok(pool)
}

#[allow(dead_code)]
pub async fn with_scratch_database<F, Fut>(schema: &str, body: F) -> Result<(), Box<dyn Error>>
where
    F: FnOnce(PgPool) -> Fut,
    Fut: Future<Output = Result<(), Box<dyn Error>>>,
{
    let admin_url = pg_test_url()?;
    require_disposable_lab(&admin_url)?;
    with_scratch_database_at(&admin_url, schema, body).await
}

// Migrations that qualify tables with public cannot be isolated by search_path.
pub(super) async fn with_scratch_database_at<F, Fut>(
    admin_url: &str,
    schema: &str,
    body: F,
) -> Result<(), Box<dyn Error>>
where
    F: FnOnce(PgPool) -> Fut,
    Fut: Future<Output = Result<(), Box<dyn Error>>>,
{
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_nanos());
    let name = format!(
        "scratch_{}_{nanos}_{}",
        std::process::id(),
        NEXT_SCRATCH.fetch_add(1, Ordering::Relaxed)
    );
    let mut admin = PgConnection::connect(admin_url).await?;
    sqlx::query(&format!("CREATE DATABASE \"{name}\""))
        .execute(&mut admin)
        .await?;
    sqlx::query(&format!("ALTER DATABASE \"{name}\" SET timezone TO 'UTC'"))
        .execute(&mut admin)
        .await?;
    let pool = PgPoolOptions::new()
        .max_connections(4)
        .connect_with(PgConnectOptions::from_str(admin_url)?.database(&name))
        .await?;
    let outcome: Result<(), Box<dyn Error>> = async {
        sqlx::raw_sql(schema).execute(&pool).await?;
        body(pool.clone()).await
    }
    .await;
    pool.close().await;
    sqlx::query(&format!("DROP DATABASE IF EXISTS \"{name}\" WITH (FORCE)"))
        .execute(&mut admin)
        .await?;
    outcome
}
