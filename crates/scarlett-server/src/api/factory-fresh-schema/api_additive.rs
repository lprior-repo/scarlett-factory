use sqlx::{Postgres, Transaction};

pub async fn install(transaction: &mut Transaction<'_, Postgres>) -> Result<(), sqlx::Error> {
    scarlett_runtime::flow::store::schema::install_in(transaction).await?;
    for migration in [
        include_str!("../../../../../migrations/0100-api-runs.sql"),
        include_str!("../../../../../migrations/0130-api-blobs.sql"),
        include_str!("../../../../../migrations/0310-api-credentials.sql"),
        include_str!("../../../../../migrations/0330-mcp-tasks.sql"),
        include_str!("../../../../../migrations/0350-stored-mcp-prompt-isolation.sql"),
        include_str!("../../../../../migrations/0430-agent-run-tools.sql"),
        include_str!("../../../../../migrations/0451-cost-controls.sql"),
        include_str!("../../../../../migrations/0461-cost-approval-consumption.sql"),
        include_str!("../../../../../migrations/0462-cost-dispatch-approval.sql"),
        include_str!("../../../../../migrations/0463-agent-call-costs.sql"),
    ] {
        sqlx::raw_sql(migration).execute(&mut **transaction).await?;
    }
    Ok(())
}
