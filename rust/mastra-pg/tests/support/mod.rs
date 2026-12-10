use std::{
    error::Error,
    future::Future,
    io,
    str::FromStr,
    sync::atomic::{AtomicU64, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

use sqlx::{Connection, PgConnection, PgPool, postgres::PgConnectOptions, postgres::PgPoolOptions};

pub mod fixtures;

const LAB_DATABASE: &str = "postgres://factory:factory@127.0.0.1:54339/scarlett_pg_workflow_test";
const LAB_ADMIN_DATABASE: &str = "postgres://factory:factory@127.0.0.1:54339/postgres";

static NEXT_SCRATCH: AtomicU64 = AtomicU64::new(0);

fn require_lab() -> Result<(), Box<dyn Error>> {
    if std::env::var("SCARLETT_PG_WORKFLOW_DISPOSABLE_DB").as_deref() != Ok("yes")
        || std::env::var("SCARLETT_PG_WORKFLOW_TEST_URL").as_deref() != Ok(LAB_DATABASE)
    {
        return Err(
            io::Error::other("workflow tests require the disposable PostgreSQL lab").into(),
        );
    }
    Ok(())
}

#[allow(dead_code)]
pub async fn pool() -> Result<PgPool, Box<dyn Error>> {
    require_lab()?;
    Ok(PgPoolOptions::new()
        .max_connections(4)
        .connect(LAB_DATABASE)
        .await?)
}

/// Runs `body` against a fresh database with `schema` applied, then drops it. The database is
/// UTC, as the dist's clock is in the recordings.
#[allow(dead_code)]
pub async fn with_scratch_database<F, Fut>(schema: &str, body: F) -> Result<(), Box<dyn Error>>
where
    F: FnOnce(PgPool) -> Fut,
    Fut: Future<Output = Result<(), Box<dyn Error>>>,
{
    require_lab()?;
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_nanos());
    let name = format!(
        "scratch_{}_{nanos}_{}",
        std::process::id(),
        NEXT_SCRATCH.fetch_add(1, Ordering::Relaxed)
    );
    let mut admin = PgConnection::connect(LAB_ADMIN_DATABASE).await?;
    sqlx::query(&format!("CREATE DATABASE \"{name}\""))
        .execute(&mut admin)
        .await?;
    sqlx::query(&format!("ALTER DATABASE \"{name}\" SET timezone TO 'UTC'"))
        .execute(&mut admin)
        .await?;
    let pool = PgPoolOptions::new()
        .max_connections(4)
        .connect_with(PgConnectOptions::from_str(LAB_ADMIN_DATABASE)?.database(&name))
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
