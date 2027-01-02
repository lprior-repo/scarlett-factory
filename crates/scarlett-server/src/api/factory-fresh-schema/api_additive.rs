pub const ADDITIVE_MIGRATIONS: &[&str] = &[
    include_str!("../../../../../migrations/0340-stored-resource-scope.sql"),
    include_str!("../../../../../migrations/0390-agent-model-selection-scope.sql"),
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
    Ok(())
}
