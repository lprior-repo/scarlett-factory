use std::{error::Error, io};

use sqlx::{PgPool, postgres::PgPoolOptions};

pub mod fixtures;

/// Builds a URL on the port the runner picked for this run (`SCARLETT_PARITY_PG_PORT`).
pub fn lab_url(database: &str) -> Result<String, Box<dyn Error>> {
    let port = std::env::var("SCARLETT_PARITY_PG_PORT")
        .map_err(|_| "SCARLETT_PARITY_PG_PORT names the runner's PostgreSQL port")?;
    Ok(format!(
        "postgres://factory:factory@127.0.0.1:{port}/{database}"
    ))
}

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
