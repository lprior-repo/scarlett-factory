use sqlx::{PgPool, Postgres, Transaction};

use super::awakeable::{FLOW_AWAKEABLES_DDL, FLOW_PROMISES_DDL};

const SCHEMA_LOCK_KEY: i64 = 7_383_917_204_611;
const SCHEMA_SQL: &str = include_str!("schema.sql");
const EFFECT_RECEIPT_SQL: &str = include_str!("../../../../../migrations/0380-effect-receipt.sql");
const SEALED_PUBLICATIONS_SQL: &str =
    include_str!("../../../../../migrations/0480-sealed-publications.sql");

fn migrations() -> [&'static str; 5] {
    let migrations = [
        SCHEMA_SQL,
        FLOW_AWAKEABLES_DDL,
        FLOW_PROMISES_DDL,
        EFFECT_RECEIPT_SQL,
        SEALED_PUBLICATIONS_SQL,
    ];
    assert!(migrations.len() == 5);
    assert!(migrations.iter().all(|migration| !migration.is_empty()));
    migrations
}

pub async fn install(pool: &PgPool) -> Result<(), sqlx::Error> {
    let migrations = migrations();
    assert!(migrations.len() == 5);
    assert!(migrations.iter().all(|migration| !migration.is_empty()));
    let mut tx: Transaction<'_, Postgres> = pool.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock($1)")
        .bind(SCHEMA_LOCK_KEY)
        .execute(&mut *tx)
        .await?;
    for migration in migrations {
        sqlx::raw_sql(migration).execute(&mut *tx).await?;
    }
    tx.commit().await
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
