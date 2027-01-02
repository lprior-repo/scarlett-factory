use crate::support::{TestResult, empty_pool};
use scarlett_runtime::flow::store::schema::install_in;
use sqlx::PgPool;

const FLOW_TABLES: [&str; 16] = [
    "graph",
    "shard",
    "run",
    "record",
    "snapshot",
    "inbox",
    "step",
    "timer",
    "machine",
    "scope",
    "budget",
    "rejection",
    "rejection_overflow",
    "awakeables",
    "promises",
    "effect_receipt",
];

async fn installed(pool: &PgPool) -> Result<Vec<String>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT tablename FROM pg_tables \
         WHERE schemaname = 'flow' AND tablename = ANY($1) ORDER BY tablename",
    )
    .bind(FLOW_TABLES.as_slice())
    .fetch_all(pool)
    .await
}

#[tokio::test]
async fn install_in_is_idempotent_and_installs_every_flow_table() -> TestResult {
    let pool = empty_pool().await?;
    let mut transaction = pool.begin().await?;
    install_in(&mut transaction).await?;
    install_in(&mut transaction).await?;
    transaction.commit().await?;

    let mut expected = FLOW_TABLES.map(str::to_owned).to_vec();
    expected.sort();
    assert_eq!(installed(&pool).await?, expected);
    Ok(())
}

#[tokio::test]
async fn failed_install_in_rolls_back_every_flow_table() -> TestResult {
    let pool = empty_pool().await?;
    sqlx::raw_sql(
        "CREATE SCHEMA flow; \
         CREATE VIEW flow.effect_receipt AS SELECT 1 AS id",
    )
    .execute(&pool)
    .await?;

    let mut transaction = pool.begin().await?;
    assert!(install_in(&mut transaction).await.is_err());
    transaction.rollback().await?;
    assert!(installed(&pool).await?.is_empty());
    Ok(())
}
