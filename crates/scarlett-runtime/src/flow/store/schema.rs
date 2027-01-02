use sqlx::{PgPool, Postgres, Transaction};

use super::awakeable::{FLOW_AWAKEABLES_DDL, FLOW_PROMISES_DDL};

const SCHEMA_LOCK_KEY: i64 = 7_383_917_204_611;
const SCHEMA_SQL: &str = include_str!("schema.sql");

fn migrations() -> [&'static str; 3] {
    let migrations = [SCHEMA_SQL, FLOW_AWAKEABLES_DDL, FLOW_PROMISES_DDL];
    assert!(migrations.len() == 3);
    assert!(migrations.iter().all(|migration| !migration.is_empty()));
    migrations
}

pub async fn install(pool: &PgPool) -> Result<(), sqlx::Error> {
    let mut tx: Transaction<'_, Postgres> = pool.begin().await?;
    install_in(&mut tx).await?;
    tx.commit().await
}

/// Applies the flow schema in the caller's transaction.
///
/// The advisory lock is transaction-scoped, as are all DDL changes. This function deliberately
/// does not commit or roll back: the caller must finish that transaction promptly. On success the
/// caller commits both the schema and lock release; on error the caller rolls back both. Keeping
/// the transaction open for unrelated work retains the installation lock for that entire period.
pub async fn install_in(
    tx: &mut Transaction<'_, Postgres>,
) -> Result<(), sqlx::Error> {
    let migrations = migrations();
    assert!(migrations.len() == 3);
    assert!(migrations.iter().all(|migration| !migration.is_empty()));
    sqlx::query("SELECT pg_advisory_xact_lock($1)")
        .bind(SCHEMA_LOCK_KEY)
        .execute(&mut **tx)
        .await?;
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
