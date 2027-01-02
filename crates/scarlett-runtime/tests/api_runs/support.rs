use scarlett_runtime::api_runs::{Identity, PageRequest, Scope, Start};
use serde_json::json;
use sqlx::{PgPool, postgres::PgConnectOptions, postgres::PgPoolOptions};
use std::str::FromStr;
use uuid::Uuid;

pub type TestResult = Result<(), Box<dyn std::error::Error>>;

pub const SOURCE: &str = "finish: done\nnodes:\n  done:\n    step: noop\n    config: {}\n";
pub const MIGRATION: &str = include_str!("../../../../migrations/0100-api-runs.sql");
pub const CONTROL_MIGRATION: &str = include_str!("../../../../migrations/0370-api-run-control.sql");

pub async fn empty_pool() -> Result<PgPool, Box<dyn std::error::Error>> {
    let url = std::env::var("SCARLETT_PG_TEST_URL")
        .map_err(|_| "SCARLETT_PG_TEST_URL is required for api_runs database tests")?;
    let base = PgConnectOptions::from_str(&url)?.database("postgres");
    let admin = PgPoolOptions::new()
        .max_connections(1)
        .connect_with(base.clone())
        .await?;
    let database = format!("scarlett_api_runs_{}", Uuid::new_v4().simple());
    sqlx::query(&format!("CREATE DATABASE \"{database}\""))
        .execute(&admin)
        .await?;
    let pool = PgPoolOptions::new()
        .max_connections(16)
        .connect_with(base.database(&database))
        .await?;
    Ok(pool)
}

pub async fn pool() -> Result<PgPool, Box<dyn std::error::Error>> {
    let pool = empty_pool().await?;
    scarlett_runtime::flow::owner::install(&pool).await?;
    sqlx::raw_sql(MIGRATION).execute(&pool).await?;
    sqlx::raw_sql(CONTROL_MIGRATION).execute(&pool).await?;
    Ok(pool)
}

pub fn scope(project: &str) -> Result<Scope, Box<dyn std::error::Error>> {
    Ok(Scope::new("acme", project)?)
}

pub fn request(key: &str, title: &str) -> Start {
    Start {
        identity: Identity::Key(key.to_owned()),
        source: SOURCE.to_owned(),
        context: json!({}),
        title: title.to_owned(),
        parent: None,
        labels: json!({"env": "test"}),
        settings: json!({"retries": 2}),
        alias: None,
    }
}

pub fn first_page(limit: usize) -> PageRequest {
    PageRequest {
        after: None,
        limit,
        include_archived: false,
        workflow: None,
    }
}
