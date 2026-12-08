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

/// Private cluster URL that `rust/parity/pg-lab-test.sh` exports; scratch databases are created
/// under its admin database.
pub fn pg_test_url() -> Result<String, Box<dyn Error>> {
    std::env::var("SCARLETT_PG_TEST_URL").map_err(|_| {
        std::io::Error::other(
            "SCARLETT_PG_TEST_URL must be set; run PG tests through rust/parity/pg-lab-test.sh",
        )
        .into()
    })
}

/// Builds a URL on the port the runner picked for this run (`SCARLETT_PARITY_PG_PORT`).
pub fn lab_url(database: &str) -> Result<String, Box<dyn Error>> {
    let port = std::env::var("SCARLETT_PARITY_PG_PORT")
        .map_err(|_| "SCARLETT_PARITY_PG_PORT names the runner's PostgreSQL port")?;
    Ok(format!(
        "postgres://factory:factory@127.0.0.1:{port}/{database}"
    ))
}

static NEXT_SCRATCH: AtomicU64 = AtomicU64::new(0);

#[allow(dead_code)]
pub async fn pool() -> Result<PgPool, Box<dyn Error>> {
    let url = lab_url("scarlett_pg_workflow_test")?;
    if std::env::var("SCARLETT_PG_WORKFLOW_DISPOSABLE_DB").as_deref() != Ok("yes")
        || std::env::var("SCARLETT_PG_WORKFLOW_TEST_URL").as_deref() != Ok(url.as_str())
    {
        return Err(
            io::Error::other("workflow tests require the disposable PostgreSQL lab").into(),
        );
    }
    Ok(PgPoolOptions::new()
        .max_connections(4)
        .connect(&url)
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
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_nanos());
    let name = format!(
        "scratch_{}_{nanos}_{}",
        std::process::id(),
        NEXT_SCRATCH.fetch_add(1, Ordering::Relaxed)
    );
    let admin_url = pg_test_url()?;
    let mut admin = PgConnection::connect(&admin_url).await?;
    sqlx::query(&format!("CREATE DATABASE \"{name}\""))
        .execute(&mut admin)
        .await?;
    sqlx::query(&format!("ALTER DATABASE \"{name}\" SET timezone TO 'UTC'"))
        .execute(&mut admin)
        .await?;
    let pool = PgPoolOptions::new()
        .max_connections(4)
        .connect_with(PgConnectOptions::from_str(&admin_url)?.database(&name))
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
