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
    include_str!("../../../../../../migrations/0577-contract-holdout-evidence.sql"),
    include_str!("../../../../../../migrations/0582-station-escalations.sql"),
    include_str!("../../../../../../migrations/0580-gitlab-pipeline-state.sql"),
    include_str!("../../../../../../migrations/0513-goal-assessment-history.sql"),
    include_str!("../../../../../../migrations/0515-improvement-decisions.sql"),
    include_str!("../../../../../../migrations/0521-improvement-comparison.sql"),
    include_str!("../../../../../../migrations/0517-goal-bet-verdicts.sql"),
    include_str!("../../../../../../migrations/0574-partial-bet-verdict.sql"),
    include_str!("../../../../../../migrations/0516-provider-project-scope.sql"),
    include_str!("../../../../../../migrations/0565-tool-provider-revoking.sql"),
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
    include_str!("../../../../../../migrations/0575-agent-call-attempts.sql"),
    include_str!("../../../../../../migrations/0540-post-merge-checks.sql"),
    include_str!("../../../../../../migrations/0572-station-learning-inputs.sql"),
    include_str!("../../../../../../migrations/0585-post-merge-corpus-replay.sql"),
    include_str!("../../../../../../migrations/0522-goal-outcome-samples.sql"),
    include_str!("../../../../../../migrations/0535-outcome-sample-attribution.sql"),
    include_str!("../../../../../../migrations/0563-learning-stations.sql"),
    include_str!("../../../../../../migrations/0583-station-skill-evidence.sql"),
    include_str!("../../../../../../migrations/0557-trusted-trial-outcomes.sql"),
    include_str!("../../../../../../migrations/0675-factory-benchmarks.sql"),
    include_str!("../../../../../../migrations/0556-work-plan-admission.sql"),
    include_str!("../../../../../../migrations/0567-planning-deferrals.sql"),
    include_str!("../../../../../../migrations/0560-budget-revisions.sql"),
    include_str!("../../../../../../migrations/0568-contract-revision-causes.sql"),
    include_str!("../../../../../../migrations/0559-board-run-change-requests.sql"),
    include_str!("../../../../../../migrations/0590-board-publication-branch.sql"),
    include_str!("../../../../../../migrations/0665-scheduler-workers.sql"),
    include_str!("../../../../../../migrations/0666-scheduler-partitions.sql"),
    include_str!("../../../../../../migrations/0667-scheduler-grants.sql"),
    include_str!("../../../../../../migrations/0668-scheduler-decisions.sql"),
    include_str!("../../../../../../migrations/0669-scheduler-measurements.sql"),
    include_str!("../../../../../../migrations/0630-routing-proposals.sql"),
    include_str!("../../../../../../migrations/0631-routing-decisions.sql"),
    include_str!("../../../../../../migrations/0632-routing-landings.sql"),
    include_str!("../../../../../../migrations/0633-routing-authority.sql"),
    include_str!("../../../../../../migrations/0634-routing-escalations.sql"),
    include_str!("../../../../../../migrations/0635-clause-scope-evidence.sql"),
    include_str!("../../../../../../migrations/0605-roadmap.sql"),
    include_str!("../../../../../../migrations/0606-roadmap-admission.sql"),
    include_str!("../../../../../../migrations/0607-roadmap-replanning.sql"),
    include_str!("../../../../../../migrations/0640-rust-gate-runs.sql"),
    include_str!("../../../../../../migrations/0610-delivery-gates.sql"),
    include_str!("../../../../../../migrations/0625-review-decisions.sql"),
    include_str!("../../../../../../migrations/0626-scheduled-report-cadences.sql"),
    include_str!("../../../../../../migrations/0600-outcome-check-order.sql"),
    include_str!("../../../../../../migrations/0601-outcome-check-evidence.sql"),
    include_str!("../../../../../../migrations/0602-outcome-cost.sql"),
    include_str!("../../../../../../migrations/0603-outcome-verdict.sql"),
    include_str!("../../../../../../migrations/0604-outcome-link-index.sql"),
    include_str!("../../../../../../migrations/0680-change-evidence.sql"),
    include_str!("../../../../../../migrations/0615-goal-laboratory.sql"),
    include_str!("../../../../../../migrations/0616-goal-variants.sql"),
    include_str!("../../../../../../migrations/0617-study-evidence.sql"),
    include_str!("../../../../../../migrations/0618-improvement-capacity.sql"),
    include_str!("../../../../../../migrations/0619-variant-funding.sql"),
    include_str!("../../../../../../migrations/0620-budget-nodes.sql"),
    include_str!("../../../../../../migrations/0621-call-attribution.sql"),
    include_str!("../../../../../../migrations/0650-clarity-interviews.sql"),
    include_str!("../../../../../../migrations/0651-clarity-work.sql"),
    include_str!("../../../../../../migrations/0652-clarity-decisions.sql"),
    include_str!("../../../../../../migrations/0653-clarity-claims.sql"),
    include_str!("../../../../../../migrations/0654-decision-escapes.sql"),
    include_str!("../../../../../../migrations/0655-engineering-findings.sql"),
    include_str!("../../../../../../migrations/0656-engineering-inputs.sql"),
    include_str!("../../../../../../migrations/0657-engineering-work.sql"),
    include_str!("../../../../../../migrations/0658-engineering-inbox.sql"),
    include_str!("../../../../../../migrations/0659-engineering-retraction.sql"),
    include_str!("../../../../../../migrations/0660-search-evidence.sql"),
    include_str!("../../../../../../migrations/0240-schedules-project-scope.sql"),
    CLEAR_INTERNAL_SCHEDULE_PROJECT,
    include_str!("../../../../../../migrations/0561-schedule-ownership.sql"),
    include_str!("../../../../../../migrations/0564-schedule-user-owner.sql"),
    include_str!("../../../../../../migrations/0570-mcp-remote-approvals.sql"),
    include_str!("../../../../../../migrations/0571-schedule-trigger-lifecycle.sql"),
    include_str!("../../../../../../migrations/0576-schedule-list-order.sql"),
    include_str!("../../../../../../migrations/0581-factory-experiments.sql"),
    include_str!("../../../../../../migrations/0584-factory-control-signals.sql"),
    include_str!("../../../../../../migrations/0586-factory-experiment-signal-times.sql"),
    include_str!("../../../../../../migrations/0587-factory-capacity-triage.sql"),
    include_str!("../../../../../../migrations/0588-factory-model-qualification.sql"),
    include_str!("../../../../../../migrations/0645-quality-actions.sql"),
    include_str!("../../../../../../migrations/0646-quality-evidence.sql"),
    include_str!("../../../../../../migrations/0647-quality-escapes.sql"),
    include_str!("../../../../../../migrations/0648-quality-authority.sql"),
    include_str!("../../../../../../migrations/0649-quality-priority.sql"),
];
use sqlx::{Postgres, Transaction};

const WORKFLOW_PROJECT: &str = include_str!("../../../../../../migrations/0400-workflow-run-project.sql");
const CLEAR_INTERNAL_SCHEDULE_PROJECT: &str =
    r#"UPDATE public.scarlett_schedules SET target = target - 'projectId'
       WHERE id = '__scarlett_notification_dispatch' AND org_id IS NULL AND project_id IS NULL
         AND target ? 'projectId' AND target->>'workflowId' = '__scarlett_notification_dispatcher'
         AND metadata @> '{"feature":"notifications","internal":true}'::jsonb"#;

async fn install_workflow_project(transaction: &mut Transaction<'_, Postgres>) -> Result<(), sqlx::Error> {
    let (runs, snapshot, index): (bool, bool, bool) = sqlx::query_as(
        "SELECT EXISTS (SELECT 1 FROM pg_attribute WHERE attrelid = 'public.scarlett_workflow_runs'::regclass
                        AND attname = 'project_id' AND NOT attisdropped),
                EXISTS (SELECT 1 FROM pg_attribute WHERE attrelid = 'public.scarlett_workflow_snapshot'::regclass
                        AND attname = 'project_id' AND NOT attisdropped),
                to_regclass('public.scarlett_workflow_runs_project_idx') IS NOT NULL",
    )
    .fetch_one(&mut **transaction)
    .await?;
    let mut statements = WORKFLOW_PROJECT.splitn(4, ';');
    for installed in [runs, snapshot, index] {
        let stmt = statements.next().ok_or_else(|| sqlx::Error::Protocol("incomplete workflow project migration".into()))?;
        if !installed {
            sqlx::query(stmt).execute(&mut **transaction).await?;
        }
    }
    let backfill = statements.next().ok_or_else(|| sqlx::Error::Protocol("missing workflow project backfill".into()))?;
    sqlx::raw_sql(backfill).execute(&mut **transaction).await?;
    sqlx::query(CLEAR_INTERNAL_SCHEDULE_PROJECT).execute(&mut **transaction).await?;
    sqlx::query(
        r#"WITH verified AS (
            SELECT d.id, min(p.id::text)::uuid AS project_id, min(p.org_id) AS org_id
            FROM public.scarlett_workflow_definitions d
            JOIN public.scarlett_workflow_runs r ON r.workflow_name = d.id
            LEFT JOIN public.projects p ON p.id::text = r.project_id
            WHERE d.project_id IS NULL AND d.org_id IS NULL
            GROUP BY d.id
            HAVING count(*) = count(p.id) AND count(DISTINCT p.id) = 1
               AND bool_or(r.header->'serializedStepGraph' = d.graph AND EXISTS (
                   SELECT 1 FROM public.factory_run_bindings b
                   WHERE b.org_id = p.org_id AND b.factory_project_id = r.project_id
                     AND b.thread_id = r."threadId" AND b.resource_id = r."resourceId"
               ) AND public.scarlett_legacy_project_id(r."threadId", r."resourceId", r.project_id) = r.project_id)
        )
        UPDATE public.scarlett_workflow_definitions d
        SET org_id = v.org_id, project_id = v.project_id
        FROM verified v
        WHERE d.id = v.id AND d.project_id IS NULL AND d.org_id IS NULL
          AND NOT EXISTS (SELECT 1 FROM public.scarlett_workflow_definitions existing
                          WHERE existing.id = v.id AND existing.org_id = v.org_id
                            AND existing.project_id = v.project_id)"#,
    )
    .execute(&mut **transaction)
    .await?;
    Ok(())
}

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
        WORKFLOW_PROJECT,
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
        "CREATE INDEX IF NOT EXISTS factory_agent_calls_run_idx ON factory_agent_calls (org_id, project_id, run_id, agent_id, provider, model);",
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
        include_str!("../../../../../../migrations/0579-source-control-targets.sql"),
        include_str!("../../../../../../migrations/0481-background-task-event-payload.sql"),
        include_str!("../../../../../../migrations/0591-background-task-notification-channel.sql"),
    ] {
        if migration == WORKFLOW_PROJECT {
            let timeout: String = sqlx::query_scalar("SHOW statement_timeout")
                .fetch_one(&mut **transaction)
                .await?;
            sqlx::query("SET LOCAL statement_timeout = '0'")
                .execute(&mut **transaction)
                .await?;
            scarlett_runtime::pg::workflow_legacy_project::install_in(transaction).await?;
            install_workflow_project(transaction).await?;
            sqlx::query("SELECT set_config('statement_timeout', $1, true)")
                .bind(timeout)
                .execute(&mut **transaction)
                .await?;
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
