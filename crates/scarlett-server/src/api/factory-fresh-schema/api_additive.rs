pub const ADDITIVE_MIGRATIONS: &[&str] = &[
    include_str!("../../../../../migrations/0310-api-credentials.sql"),
    include_str!("../../../../../migrations/0340-stored-resource-scope.sql"),
    include_str!("../../../../../migrations/0390-agent-model-selection-scope.sql"),
    include_str!("../../../../../migrations/0430-agent-run-tools.sql"),
    include_str!("../../../../../migrations/0440-agent-run-tools-scope.sql"),
    include_str!("../../../../../migrations/0482-agent-thread-leases.sql"),
    include_str!("../../../../../migrations/0452-a2a-tasks.sql"),
];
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
        include_str!("../../../../../migrations/0450-fabro-auth-sessions.sql"),
        include_str!("../../../../../migrations/0453-background-task-events.sql"),
        include_str!("../../../../../migrations/0454-fb11-automations.sql"),
        include_str!("../../../../../migrations/0482-agent-thread-leases.sql"),
        include_str!("../../../../../migrations/0493-agent-queue-work.sql"),
        include_str!("../../../../../migrations/0452-a2a-tasks.sql"),
    ] {
        sqlx::raw_sql(migration).execute(&mut **transaction).await?;
    }
    Ok(())
}
