use sqlx::{PgPool, Postgres, Transaction};

use super::awakeable::{FLOW_AWAKEABLES_DDL, FLOW_PROMISES_DDL};

const SCHEMA_LOCK_KEY: i64 = 7_383_917_204_611;
const SCHEMA_SQL: &str = include_str!("schema.sql");
const RUN_STREAM_SQL: &str = include_str!("../../../../../migrations/0320-run-stream.sql");
const RUN_STREAM_RECORD_FK_SQL: &str =
    include_str!("../../../../../migrations/0321-run-stream-record-fk.sql");
const EFFECT_RECEIPT_SQL: &str = include_str!("../../../../../migrations/0380-effect-receipt.sql");

fn migrations() -> [&'static str; 6] {
    let migrations = [
        SCHEMA_SQL,
        FLOW_AWAKEABLES_DDL,
        FLOW_PROMISES_DDL,
        RUN_STREAM_SQL,
        RUN_STREAM_RECORD_FK_SQL,
        EFFECT_RECEIPT_SQL,
    ];
    assert!(migrations.len() == 6);
    assert!(migrations.iter().all(|migration| !migration.is_empty()));
    migrations
}

pub async fn install(pool: &PgPool) -> Result<(), sqlx::Error> {
    let migrations = migrations();
    assert!(migrations.len() == 6);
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
        assert!(migrations().contains(&RUN_STREAM_SQL));
        assert!(RUN_STREAM_SQL.contains("CREATE TABLE IF NOT EXISTS flow.run_stream"));
        assert!(migrations().contains(&RUN_STREAM_RECORD_FK_SQL));
        assert!(RUN_STREAM_RECORD_FK_SQL.contains("ON UPDATE CASCADE"));
    }
}
