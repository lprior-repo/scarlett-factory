pub const ADDITIVE_MIGRATIONS: &[&str] = &[
    include_str!("../../../../../migrations/0310-api-credentials.sql"),
    include_str!("../../../../../migrations/0430-agent-run-tools.sql"),
];
use sqlx::{Postgres, Transaction};

pub async fn install(transaction: &mut Transaction<'_, Postgres>) -> Result<(), sqlx::Error> {
    scarlett_runtime::flow::store::schema::install_in(transaction).await?;
    sqlx::raw_sql(include_str!("../../../../../migrations/0100-api-runs.sql"))
        .execute(&mut **transaction)
        .await?;
    sqlx::raw_sql(include_str!("../../../../../migrations/0130-api-blobs.sql"))
        .execute(&mut **transaction)
        .await?;
    sqlx::raw_sql(include_str!("../../../../../migrations/0454-fb11-automations.sql"))
        .execute(&mut **transaction)
        .await?;
    sqlx::raw_sql(include_str!("../../../../../migrations/0310-api-credentials.sql"))
        .execute(&mut **transaction)
        .await?;
    Ok(())
}
