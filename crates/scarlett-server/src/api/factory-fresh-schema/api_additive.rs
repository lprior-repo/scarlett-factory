use sqlx::{Postgres, Transaction};

pub const ADDITIVE_MIGRATIONS: &[&str] = &[
    include_str!("../../../../../migrations/0310-api-credentials.sql"),
    include_str!("../../../../../migrations/0340-stored-resource-scope.sql"),
    include_str!("../../../../../migrations/0390-agent-model-selection-scope.sql"),
    include_str!("../../../../../migrations/0430-agent-run-tools.sql"),
    include_str!("../../../../../migrations/0440-agent-run-tools-scope.sql"),
    include_str!("../../../../../migrations/0455-remote-sandboxes.sql"),
];

pub async fn install(transaction: &mut Transaction<'_, Postgres>) -> Result<(), sqlx::Error> {
    scarlett_runtime::flow::store::schema::install_in(transaction).await?;
    for migration in [
        include_str!("../../../../../migrations/0100-api-runs.sql"),
        include_str!("../../../../../migrations/0130-api-blobs.sql"),
        include_str!("../../../../../migrations/0255-api-run-changes.sql"),
        include_str!("../../../../../migrations/0310-api-credentials.sql"),
        include_str!("../../../../../migrations/0330-mcp-tasks.sql"),
        include_str!("../../../../../migrations/0340-stored-resource-scope.sql"),
        include_str!("../../../../../migrations/0350-stored-mcp-prompt-isolation.sql"),
        include_str!("../../../../../migrations/0390-agent-model-selection-scope.sql"),
        include_str!("../../../../../migrations/0430-agent-run-tools.sql"),
        include_str!("../../../../../migrations/0440-agent-run-tools-scope.sql"),
        include_str!("../../../../../migrations/0455-remote-sandboxes.sql"),
        include_str!("../../../../../migrations/0485-fb09-run-lineage.sql"),
        include_str!("../../../../../migrations/0486-fb07-capture-coverage.sql"),
        include_str!("../../../../../migrations/0492-fb11-run-provenance.sql"),
    ] {
        sqlx::raw_sql(migration).execute(&mut **transaction).await?;
    }
    Ok(())
}
