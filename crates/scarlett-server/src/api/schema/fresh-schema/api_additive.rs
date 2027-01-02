pub const ADDITIVE_MIGRATIONS: &[&str] = &[
    include_str!("../../../../../../migrations/0190-scarlett-api-insights.sql"),
    include_str!("../../../../../../migrations/0310-api-credentials.sql"),
    include_str!("../../../../../../migrations/0340-stored-resource-scope.sql"),
    include_str!("../../../../../../migrations/0390-agent-model-selection-scope.sql"),
    include_str!("../../../../../../migrations/0430-agent-run-tools.sql"),
    include_str!("../../../../../../migrations/0440-agent-run-tools-scope.sql"),
    include_str!("../../../../../../migrations/0468-agent-knowledge-config.sql"),
    include_str!("../../../../../../migrations/0474-stored-workflow-scope.sql"),
    include_str!("../../../../../../migrations/0482-agent-thread-leases.sql"),
    include_str!("../../../../../../migrations/0487-ma16-vault-grants.sql"),
    include_str!("../../../../../../migrations/0452-a2a-tasks.sql"),
    include_str!("../../../../../../migrations/0488-experiment-request-context.sql"),
    include_str!("../../../../../../migrations/0510-project-classifiers.sql"),
    include_str!("../../../../../../migrations/0511-goal-assessments.sql"),
    include_str!("../../../../../../migrations/0512-verification-holdout-misses.sql"),
    include_str!("../../../../../../migrations/0513-goal-assessment-history.sql"),
    include_str!("../../../../../../migrations/0515-improvement-decisions.sql"),
    include_str!("../../../../../../migrations/0521-improvement-comparison.sql"),
    include_str!("../../../../../../migrations/0517-goal-bet-verdicts.sql"),
    include_str!("../../../../../../migrations/0516-provider-project-scope.sql"),
    include_str!("../../../../../../migrations/0518-accepted-outcomes.sql"),
    include_str!("../../../../../../migrations/0520-trace-export-cursors.sql"),
    include_str!("../../../../../../migrations/0534-clause-contracts.sql"),
    include_str!("../../../../../../migrations/0536-fleet-project-identity.sql"),
    include_str!("../../../../../../migrations/0538-goal-assessment-operations.sql"),
    include_str!("../../../../../../migrations/0539-contract-submissions.sql"),
    include_str!("../../../../../../migrations/0562-locked-station-contracts.sql"),
    include_str!("../../../../../../migrations/0542-scheduled-reports.sql"),
    include_str!("../../../../../../migrations/0547-work-item-landings.sql"),
    include_str!("../../../../../../migrations/0553-lane-admissions.sql"),
    include_str!("../../../../../../migrations/0554-landing-capacity-dimensions.sql"),
    include_str!("../../../../../../migrations/0555-goal-budget-states.sql"),
    include_str!("../../../../../../migrations/0569-goal-budget-agent-approvals.sql"),
    include_str!("../../../../../../migrations/0540-post-merge-checks.sql"),
    include_str!("../../../../../../migrations/0522-goal-outcome-samples.sql"),
    include_str!("../../../../../../migrations/0535-outcome-sample-attribution.sql"),
    include_str!("../../../../../../migrations/0563-learning-stations.sql"),
    include_str!("../../../../../../migrations/0557-trusted-trial-outcomes.sql"),
    include_str!("../../../../../../migrations/0556-work-plan-admission.sql"),
    include_str!("../../../../../../migrations/0560-budget-revisions.sql"),
    include_str!("../../../../../../migrations/0568-contract-revision-causes.sql"),
    include_str!("../../../../../../migrations/0559-board-run-change-requests.sql"),
    include_str!("../../../../../../migrations/0240-schedules-project-scope.sql"),
    include_str!("../../../../../../migrations/0561-schedule-ownership.sql"),
    include_str!("../../../../../../migrations/0564-schedule-user-owner.sql"),
];
use sqlx::{Postgres, Transaction};

pub async fn install(transaction: &mut Transaction<'_, Postgres>) -> Result<i64, sqlx::Error> {
    scarlett_runtime::flow::store::schema::install_in(transaction).await?;
    for migration in [
        include_str!("../../../../../../migrations/0100-api-runs.sql"),
        include_str!("../../../../../../migrations/0552-run-pairing.sql"),
        include_str!("../../../../../../migrations/0370-api-run-control.sql"),
        include_str!("../../../../../../migrations/0130-api-blobs.sql"),
        include_str!("../../../../../../migrations/0255-api-run-changes.sql"),
        include_str!("../../../../../../migrations/0150-api-sessions.sql"),
        include_str!("../../../../../../migrations/0250-api-run-logs.sql"),
        include_str!("../../../../../../migrations/0310-api-credentials.sql"),
        include_str!("../../../../../../migrations/0330-mcp-tasks.sql"),
        include_str!("../../../../../../migrations/0350-stored-mcp-prompt-isolation.sql"),
        include_str!("../../../../../../migrations/0400-workflow-run-project.sql"),
        include_str!("../../../../../../migrations/0420-ma11-observability-project.sql"),
        include_str!("../../../../../../migrations/0430-agent-run-tools.sql"),
        include_str!("../../../../../../migrations/0440-agent-run-tools-scope.sql"),
        include_str!("../../../../../../migrations/0450-auth-sessions.sql"),
        include_str!("../../../../../../migrations/0468-agent-knowledge-config.sql"),
        include_str!("../../../../../../migrations/0451-cost-controls.sql"),
        include_str!("../../../../../../migrations/0560-budget-revisions.sql"),
        include_str!("../../../../../../migrations/0452-a2a-tasks.sql"),
        include_str!("../../../../../../migrations/0453-background-task-events.sql"),
        include_str!("../../../../../../migrations/0493-agent-queue-work.sql"),
        include_str!("../../../../../../migrations/0454-fb11-automations.sql"),
        include_str!("../../../../../../migrations/0455-remote-sandboxes.sql"),
        include_str!("../../../../../../migrations/0456-run-admission.sql"),
        include_str!("../../../../../../migrations/0457-fb11-automation-provenance.sql"),
        include_str!("../../../../../../migrations/0461-session-turn-leases.sql"),
        include_str!("../../../../../../migrations/0462-cost-dispatch-approval.sql"),
        include_str!("../../../../../../migrations/0463-agent-call-costs.sql"),
        include_str!("../../../../../../migrations/0466-retire-worker-records.sql"),
        include_str!("../../../../../../migrations/0471-flow-step-attempt-times.sql"),
        include_str!("../../../../../../migrations/0472-run-configuration-revisions.sql"),
        include_str!("../../../../../../migrations/0478-wf-lifecycle.sql"),
        include_str!("../../../../../../migrations/0479-remote-sandbox-provisioning.sql"),
        include_str!("../../../../../../migrations/0482-agent-thread-leases.sql"),
        include_str!("../../../../../../migrations/0484-session-turn-event-outbox.sql"),
        include_str!("../../../../../../migrations/0485-fb09-run-lineage.sql"),
        include_str!("../../../../../../migrations/0486-fb07-capture-coverage.sql"),
        include_str!("../../../../../../migrations/0487-ma16-vault-grants.sql"),
        include_str!("../../../../../../migrations/0491-run-environment-local-policy.sql"),
        include_str!("../../../../../../migrations/0492-fb11-run-provenance.sql"),
        include_str!("../../../../../../migrations/0496-run-pull-effects.sql"),
        include_str!("../../../../../../migrations/0481-background-task-event-payload.sql"),
    ] {
        if migration.contains("scarlett_legacy_project_id") {
            let timeout: String = sqlx::query_scalar("SHOW statement_timeout")
                .fetch_one(&mut **transaction)
                .await?;
            sqlx::query("SET LOCAL statement_timeout = '0'")
                .execute(&mut **transaction)
                .await?;
            scarlett_runtime::pg::workflow_legacy_project::install_in(transaction).await?;
            let result = sqlx::raw_sql(migration).execute(&mut **transaction).await;
            let restore = sqlx::query("SELECT set_config('statement_timeout', $1, true)")
                .bind(timeout)
                .execute(&mut **transaction)
                .await;
            match (result, restore) {
                (Err(error), _) => return Err(error),
                (Ok(_), Err(error)) => return Err(error),
                (Ok(_), Ok(_)) => {}
            }
        } else {
            sqlx::raw_sql(migration).execute(&mut **transaction).await?;
        }
    }
    sqlx::query_scalar(
        "SELECT count(*) FROM public.scarlett_workflow_runs WHERE project_id IS NULL",
    )
    .fetch_one(&mut **transaction)
    .await
}
