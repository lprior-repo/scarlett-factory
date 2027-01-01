use sqlx::{Postgres, Transaction};

const API_RUNS: &str = include_str!("../../../../../migrations/0100-api-runs.sql");

pub(super) async fn install(
    transaction: &mut Transaction<'_, Postgres>,
) -> Result<(), sqlx::Error> {
    sqlx::raw_sql(API_RUNS).execute(&mut **transaction).await?;
    Ok(())
}
