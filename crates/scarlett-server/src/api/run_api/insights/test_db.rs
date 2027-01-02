use std::sync::Arc;

use sqlx::postgres::{PgConnectOptions, PgPool, PgPoolOptions};
use uuid::Uuid;

use super::Scope;
use super::runs::StoredRuns;
use super::store::PostgresInsightsStore;

static RUNTIME_INSTALL: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(1);

pub async fn install_runtime(pool: &PgPool) {
    let _permit = RUNTIME_INSTALL.acquire().await.expect("runtime installation permit");
    scarlett_runtime::flow::owner::install(pool).await.expect("runtime installation");
}

pub const MIGRATION: &str =
    include_str!("../../../../../../migrations/0190-scarlett-api-insights.sql");

pub fn options() -> PgConnectOptions {
    std::env::var("SCARLETT_PG_TEST_URL")
        .expect("SCARLETT_PG_TEST_URL must name a disposable database")
        .parse()
        .expect("SCARLETT_PG_TEST_URL must be a database URL")
}

pub async fn connect(options: PgConnectOptions, connections: u32) -> PgPool {
    PgPoolOptions::new()
        .max_connections(connections)
        .connect_with(options)
        .await
        .expect("test database")
}

pub async fn create(owner: Option<&str>) -> String {
    let admin = connect(options(), 1).await;
    let name = format!("fb15_{}", Uuid::new_v4().simple());
    let owner = owner.map_or(String::new(), |owner| format!(" OWNER {owner}"));
    sqlx::query(&format!("CREATE DATABASE {name}{owner}"))
        .execute(&admin)
        .await
        .expect("create database");
    name
}

pub async fn migrated(connections: u32) -> (PgPool, String) {
    let name = create(None).await;
    let pool = connect(options().database(&name), connections).await;
    sqlx::raw_sql(MIGRATION)
        .execute(&pool)
        .await
        .expect("migration 0190");
    (pool, name)
}

pub async fn database() -> PgPool {
    migrated(8).await.0
}

pub fn store(pool: &PgPool) -> PostgresInsightsStore {
    PostgresInsightsStore::new(pool.clone(), Arc::new(StoredRuns(pool.clone())))
}

pub fn scope(tag: u8) -> Scope {
    Scope {
        org_id: format!("org-{tag}"),
        project_id: Uuid::from_u128(0xfb15_0000_0000_0000_0000_0000_0000_0000 + u128::from(tag)),
    }
}
