use sqlx::{PgPool, postgres::PgConnectOptions, postgres::PgPoolOptions};

use crate::flow::{owner, steps::model, store::schema};

type TestResult = Result<(), Box<dyn std::error::Error>>;
type PoolResult = Result<PgPool, Box<dyn std::error::Error>>;

async fn database() -> PoolResult {
    let options: PgConnectOptions = std::env::var("SCARLETT_PG_TEST_URL")?.parse()?;
    let admin = PgPoolOptions::new()
        .max_connections(1)
        .connect_with(options.clone())
        .await?;
    let name = format!("fb15_receipt_{}", uuid::Uuid::new_v4().simple());
    sqlx::query(&format!("CREATE DATABASE {name}"))
        .execute(&admin)
        .await?;
    Ok(PgPoolOptions::new()
        .max_connections(4)
        .connect_with(options.database(&name))
        .await?)
}

async fn cache_write_columns(pool: &PgPool) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT count(*) FROM information_schema.columns
         WHERE table_schema = 'flow' AND table_name = 'model_receipt'
           AND column_name = ANY($1::text[])",
    )
    .bind(["cache_write_tokens", "long_cache_write_tokens"].as_slice())
    .fetch_one(pool)
    .await
}

async fn legacy_database() -> PoolResult {
    let pool = database().await?;
    schema::install(&pool).await?;
    let mut tx = pool.begin().await?;
    model::install_in(&mut tx).await?;
    tx.commit().await?;
    assert_eq!(cache_write_columns(&pool).await?, 0);
    Ok(pool)
}

#[tokio::test]
async fn fresh_install_adds_cache_write_columns_twice() -> TestResult {
    assert!(owner::post_receipt_migrations().contains(&include_str!(
        "../../../../../migrations/0459-receipt-cache-write.sql"
    )));
    let pool = database().await?;
    owner::install(&pool).await?;
    assert_eq!(cache_write_columns(&pool).await?, 2);
    owner::install(&pool).await?;
    assert_eq!(cache_write_columns(&pool).await?, 2);
    Ok(())
}

#[tokio::test]
async fn legacy_database_upgrades_cache_write_columns() -> TestResult {
    let pool = legacy_database().await?;
    owner::upgrade_receipts(&pool).await?;
    assert_eq!(cache_write_columns(&pool).await?, 2);
    Ok(())
}

#[tokio::test]
async fn concurrent_servers_upgrade_cache_write_columns_once() -> TestResult {
    let pool = legacy_database().await?;
    let (first, second) = tokio::join!(
        owner::upgrade_receipts(&pool),
        owner::upgrade_receipts(&pool)
    );
    first?;
    second?;
    assert_eq!(cache_write_columns(&pool).await?, 2);
    Ok(())
}
