use scarlett_runtime::api_runs::{Identity, PageRequest, Scope, Start};
use serde_json::json;
use sqlx::{PgPool, postgres::PgConnectOptions, postgres::PgPoolOptions};
use std::str::FromStr;
use uuid::Uuid;

pub type TestResult = Result<(), Box<dyn std::error::Error>>;

pub const SOURCE: &str = "finish: done\nnodes:\n  done:\n    step: noop\n    config: {}\n";
pub const MIGRATION: &str = include_str!("../../../../migrations/0100-api-runs.sql");
pub const CONTROL_MIGRATION: &str = include_str!("../../../../migrations/0370-api-run-control.sql");
const BLOBS: &str = include_str!("../../../../migrations/0130-api-blobs.sql");
const CHANGES: &str = include_str!("../../../../migrations/0255-api-run-changes.sql");
const LINEAGE: &str = include_str!("../../../../migrations/0485-fb09-run-lineage.sql");
const COVERAGE: &str = include_str!("../../../../migrations/0486-fb07-capture-coverage.sql");
const PROVENANCE: &str = include_str!("../../../../migrations/0492-fb11-run-provenance.sql");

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
    pool_with(&[
        MIGRATION,
        BLOBS,
        CHANGES,
        CONTROL_MIGRATION,
        LINEAGE,
        COVERAGE,
        PROVENANCE,
    ])
    .await
}

pub async fn pool_without_lineage() -> Result<PgPool, Box<dyn std::error::Error>> {
    pool_with(&[MIGRATION, BLOBS, CHANGES, CONTROL_MIGRATION, COVERAGE]).await
}

async fn pool_with(migrations: &[&str]) -> Result<PgPool, Box<dyn std::error::Error>> {
    let pool = empty_pool().await?;
    scarlett_runtime::flow::owner::install(&pool).await?;
    for migration in migrations {
        sqlx::raw_sql(migration).execute(&pool).await?;
    }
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
