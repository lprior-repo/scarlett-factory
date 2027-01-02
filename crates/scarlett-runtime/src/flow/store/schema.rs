use sqlx::{PgPool, Postgres, Transaction};

use super::awakeable::{FLOW_AWAKEABLES_DDL, FLOW_PROMISES_DDL};

const SCHEMA_LOCK_KEY: i64 = 7_383_917_204_611;
const SCHEMA_SQL: &str = include_str!("schema.sql");
const API_RUNS_SQL: &str = include_str!("../../../../../migrations/0100-api-runs.sql");
const RUN_ADMISSION_SQL: &str = include_str!("../../../../../migrations/0456-run-admission.sql");
const RUN_STREAM_SQL: &str = include_str!("../../../../../migrations/0320-run-stream.sql");
const RUN_STREAM_RECORD_FK_SQL: &str =
    include_str!("../../../../../migrations/0321-run-stream-record-fk.sql");
const EFFECT_RECEIPT_SQL: &str = include_str!("../../../../../migrations/0380-effect-receipt.sql");
const RUN_CONTROL_SQL: &str = include_str!("../../../../../migrations/0483-flow-run-control.sql");
const API_RUN_CONTROL_SQL: &str =
    include_str!("../../../../../migrations/0370-api-run-control.sql");
const STEP_ATTEMPT_TIMES_SQL: &str =
    include_str!("../../../../../migrations/0471-flow-step-attempt-times.sql");
const CONFIGURATION_REVISIONS_SQL: &str =
    include_str!("../../../../../migrations/0472-run-configuration-revisions.sql");
const BUDGET_PROVISION_SQL: &str =
    include_str!("../../../../../migrations/0495-flow-budget-provision.sql");
const RUN_SIGNAL_SQL: &str =
    include_str!("../../../../../migrations/0489-flow-run-signal.sql");
const SEALED_PUBLICATIONS_SQL: &str =
    include_str!("../../../../../migrations/0480-sealed-publications.sql");
const API_RUN_LOGS_SQL: &str = include_str!("../../../../../migrations/0250-api-run-logs.sql");

fn migrations() -> &'static [&'static str] {
    &[
        SCHEMA_SQL,
        FLOW_AWAKEABLES_DDL,
        FLOW_PROMISES_DDL,
        API_RUNS_SQL,
        RUN_ADMISSION_SQL,
        RUN_STREAM_SQL,
        RUN_STREAM_RECORD_FK_SQL,
        EFFECT_RECEIPT_SQL,
        RUN_CONTROL_SQL,
        API_RUN_CONTROL_SQL,
        STEP_ATTEMPT_TIMES_SQL,
        RUN_SIGNAL_SQL,
        CONFIGURATION_REVISIONS_SQL,
        SEALED_PUBLICATIONS_SQL,
        API_RUN_LOGS_SQL,
        BUDGET_PROVISION_SQL,
        include_str!("../../../../../migrations/0499-flow-inactivity.sql"),
        include_str!("../../../../../migrations/0514-flow-recovery-evidence.sql"),
        include_str!("../../../../../migrations/0524-flow-intervention-audit.sql"),
        include_str!("../../../../../migrations/0539-flow-version-bundles.sql"),
        include_str!("../../../../../migrations/0540-flow-inline-bundles.sql"),
        include_str!("../../../../../migrations/0543-flow-stalled-recovery.sql"),
        include_str!("../../../../../migrations/0544-run-stage-views.sql"),
        include_str!("../../../../../migrations/0531-api-run-stage-checkpoints.sql"),
        include_str!("../../../../../migrations/0538-stage-checkpoint-details.sql"),
        include_str!("../../../../../migrations/0541-stage-checkpoint-intents.sql"),
        include_str!("../../../../../migrations/0546-positioned-checkpoints.sql"),
        include_str!("../../../../../migrations/0545-artifact-size-notices.sql"),
        include_str!("../../../../../migrations/0549-checkpoint-run-diff.sql"),
        include_str!("../../../../../migrations/0533-worker-identities.sql"),
        include_str!("../../../../../migrations/0548-sealed-publication-verifiers.sql"),
    ]
}

pub async fn install(pool: &PgPool) -> Result<(), sqlx::Error> {
    let mut tx: Transaction<'_, Postgres> = pool.begin().await?;
    install_in(&mut tx).await?;
    tx.commit().await
}

pub async fn install_in(tx: &mut Transaction<'_, Postgres>) -> Result<(), sqlx::Error> {
    let migrations = migrations();
    assert!(migrations.iter().all(|migration| !migration.is_empty()));
    sqlx::query("SELECT pg_advisory_xact_lock($1)")
        .bind(SCHEMA_LOCK_KEY)
        .execute(&mut **tx)
        .await?;
    for &migration in migrations {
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
        assert!(migrations().contains(&API_RUNS_SQL));
        assert!(migrations().contains(&RUN_ADMISSION_SQL));
        assert!(migrations().contains(&CONFIGURATION_REVISIONS_SQL));
        assert!(migrations().contains(&RUN_STREAM_SQL));
        assert!(RUN_STREAM_SQL.contains("CREATE TABLE IF NOT EXISTS flow.run_stream"));
        assert!(migrations().contains(&RUN_STREAM_RECORD_FK_SQL));
        assert!(RUN_STREAM_RECORD_FK_SQL.contains("ON UPDATE CASCADE"));
        assert!(migrations().contains(&RUN_CONTROL_SQL));
        assert!(RUN_CONTROL_SQL.contains("CREATE TABLE IF NOT EXISTS flow.run_control"));
        assert!(migrations().contains(&API_RUN_CONTROL_SQL));
        assert!(API_RUN_CONTROL_SQL.contains("FOREIGN KEY (retried_from)"));
        assert!(
            API_RUN_CONTROL_SQL.contains("DROP INDEX IF EXISTS scarlett_api_runs_retried_from")
        );
        assert!(migrations().contains(&STEP_ATTEMPT_TIMES_SQL));
        assert!(STEP_ATTEMPT_TIMES_SQL.contains("started_at"));
        assert!(STEP_ATTEMPT_TIMES_SQL.contains("finished_at"));
        assert!(migrations().contains(&RUN_SIGNAL_SQL));
        assert!(RUN_SIGNAL_SQL.contains("CREATE TABLE IF NOT EXISTS flow.run_signal"));
        assert!(RUN_SIGNAL_SQL.contains("UNIQUE (run_id, dedupe_key)"));
        assert!(migrations().contains(&RUN_CONTROL_SQL));
        assert!(RUN_CONTROL_SQL.contains("CREATE TABLE IF NOT EXISTS flow.run_control"));
        assert!(SCHEMA_SQL.contains("CREATE TABLE IF NOT EXISTS flow.hold"));
    }
}
