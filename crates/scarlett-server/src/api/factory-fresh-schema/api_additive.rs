pub const ADDITIVE_MIGRATIONS: &[&str] = &[
    include_str!("../../../../../migrations/0310-api-credentials.sql"),
    include_str!("../../../../../migrations/0340-stored-resource-scope.sql"),
    include_str!("../../../../../migrations/0390-agent-model-selection-scope.sql"),
    include_str!("../../../../../migrations/0430-agent-run-tools.sql"),
    include_str!("../../../../../migrations/0440-agent-run-tools-scope.sql"),
    include_str!("../../../../../migrations/0455-remote-sandboxes.sql"),
    include_str!("../../../../../migrations/0471-flow-step-attempt-times.sql"),
    include_str!("../../../../../migrations/0472-run-configuration-revisions.sql"),
    include_str!("../../../../../migrations/0479-remote-sandbox-provisioning.sql"),
    include_str!("../../../../../migrations/0491-run-environment-local-policy.sql"),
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
        include_str!("../../../../../migrations/0440-agent-run-tools-scope.sql"),
        include_str!("../../../../../migrations/0450-fabro-auth-sessions.sql"),
        include_str!("../../../../../migrations/0454-fb11-automations.sql"),
        include_str!("../../../../../migrations/0455-remote-sandboxes.sql"),
        include_str!("../../../../../migrations/0456-run-admission.sql"),
        include_str!("../../../../../migrations/0471-flow-step-attempt-times.sql"),
        include_str!("../../../../../migrations/0472-run-configuration-revisions.sql"),
        include_str!("../../../../../migrations/0479-remote-sandbox-provisioning.sql"),
        include_str!("../../../../../migrations/0491-run-environment-local-policy.sql"),
    ] {
        sqlx::raw_sql(migration).execute(&mut **transaction).await?;
    }
    Ok(())
}
