use std::{error::Error, io};

use sqlx::{PgPool, postgres::PgPoolOptions};

#[allow(dead_code)]
pub mod factory_schema;
pub mod fixtures;

const LAB_DATABASE: &str = "postgres://factory:factory@127.0.0.1:54339/scarlett_pg_workflow_test";

pub async fn pool() -> Result<PgPool, Box<dyn Error>> {
    if std::env::var("SCARLETT_PG_WORKFLOW_DISPOSABLE_DB").as_deref() != Ok("yes")
        || std::env::var("SCARLETT_PG_WORKFLOW_TEST_URL").as_deref() != Ok(LAB_DATABASE)
    {
        return Err(
            io::Error::other("workflow tests require the disposable PostgreSQL lab").into(),
        );
    }
    Ok(PgPoolOptions::new()
        .max_connections(4)
        .connect(LAB_DATABASE)
        .await?)
}
