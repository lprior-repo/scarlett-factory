use sqlx::{PgPool, Postgres, Transaction};

use crate::flow::steps::model;

const SCHEMA_LOCK_KEY: i64 = 7_383_917_204_611;
const RECEIPT_CACHE_WRITE_SQL: &str =
    include_str!("../../../../../migrations/0459-receipt-cache-write.sql");

pub fn post_receipt_migrations() -> &'static [&'static str] {
    &[RECEIPT_CACHE_WRITE_SQL]
}

pub async fn upgrade_receipts(pool: &PgPool) -> Result<(), sqlx::Error> {
    let mut tx = pool.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock($1)")
        .bind(SCHEMA_LOCK_KEY)
        .execute(&mut *tx)
        .await?;
    install_in(&mut tx).await?;
    tx.commit().await
}

pub(super) async fn install_in(tx: &mut Transaction<'_, Postgres>) -> Result<(), sqlx::Error> {
    model::install_in(tx).await?;
    for migration in post_receipt_migrations() {
        assert!(!migration.is_empty());
        sqlx::raw_sql(migration).execute(&mut **tx).await?;
    }
    Ok(())
}
