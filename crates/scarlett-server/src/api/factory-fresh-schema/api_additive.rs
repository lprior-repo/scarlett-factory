use sqlx::{Postgres, Transaction};

const API_RUNS: &str = include_str!("../../../../../migrations/0100-api-runs.sql");
const API_RUN_STREAM: &str = include_str!("../../../../../migrations/0101-api-run-stream.sql");

pub(super) async fn install(
    transaction: &mut Transaction<'_, Postgres>,
) -> Result<(), sqlx::Error> {
    sqlx::raw_sql(API_RUNS).execute(&mut **transaction).await?;
    sqlx::raw_sql(API_RUN_STREAM).execute(&mut **transaction).await?;
    Ok(())
}
