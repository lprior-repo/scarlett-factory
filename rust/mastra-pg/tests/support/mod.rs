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

fn pg_test_url() -> Result<String, Box<dyn Error>> {
    std::env::var("SCARLETT_PG_TEST_URL").map_err(|_| {
        io::Error::other(
            "SCARLETT_PG_TEST_URL must be set; run PG tests through rust/parity/pg-lab-test.sh",
        )
        .into()
    })
}

static NEXT_SCRATCH: AtomicU64 = AtomicU64::new(0);

#[allow(dead_code)]
pub async fn pool() -> Result<PgPool, Box<dyn Error>> {
    let options = PgConnectOptions::from_str(&pg_test_url()?)?;
    Ok(PgPoolOptions::new()
        .max_connections(4)
        .connect_with(options)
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
