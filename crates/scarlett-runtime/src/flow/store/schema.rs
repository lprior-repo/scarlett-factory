use sqlx::{PgPool, Postgres, Transaction};

use super::awakeable::{FLOW_AWAKEABLES_DDL, FLOW_PROMISES_DDL};

const SCHEMA_LOCK_KEY: i64 = 7_383_917_204_611;
const SCHEMA_SQL: &str = include_str!("schema.sql");
const EFFECT_RECEIPT_SQL: &str = include_str!("../../../../../migrations/0380-effect-receipt.sql");

fn migrations() -> [&'static str; 4] {
    let migrations = [
        SCHEMA_SQL,
        FLOW_AWAKEABLES_DDL,
        FLOW_PROMISES_DDL,
        EFFECT_RECEIPT_SQL,
    ];
    assert!(migrations.len() == 4);
    assert!(migrations.iter().all(|migration| !migration.is_empty()));
    migrations
}

pub async fn install(pool: &PgPool) -> Result<(), sqlx::Error> {
    let mut tx: Transaction<'_, Postgres> = pool.begin().await?;
    install_in(&mut tx).await?;
    tx.commit().await
}

pub async fn install_in(tx: &mut Transaction<'_, Postgres>) -> Result<(), sqlx::Error> {
    lock(tx).await?;
    apply(tx).await
}

pub async fn install_if_missing_in(tx: &mut Transaction<'_, Postgres>) -> Result<(), sqlx::Error> {
    lock(tx).await?;
    let exists: bool = sqlx::query_scalar("SELECT to_regclass('flow.run') IS NOT NULL")
        .fetch_one(&mut **tx)
        .await?;
    if !exists {
        apply(tx).await?;
    }
    Ok(())
}

async fn lock(tx: &mut Transaction<'_, Postgres>) -> Result<(), sqlx::Error> {
    sqlx::query("SELECT pg_advisory_xact_lock($1)")
        .bind(SCHEMA_LOCK_KEY)
        .execute(&mut **tx)
        .await?;
    Ok(())
}

async fn apply(tx: &mut Transaction<'_, Postgres>) -> Result<(), sqlx::Error> {
    let migrations = migrations();
    assert!(migrations.len() == 4);
    assert!(migrations.iter().all(|migration| !migration.is_empty()));
    for migration in migrations {
        sqlx::raw_sql(migration).execute(&mut **tx).await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn migrations_include_durable_promise_tables() {
        assert!(migrations().contains(&FLOW_AWAKEABLES_DDL));
        assert!(migrations().contains(&FLOW_PROMISES_DDL));
        assert!(FLOW_AWAKEABLES_DDL.contains("CREATE TABLE IF NOT EXISTS flow.awakeables"));
        assert!(FLOW_PROMISES_DDL.contains("CREATE TABLE IF NOT EXISTS flow.promises"));
    }
}
