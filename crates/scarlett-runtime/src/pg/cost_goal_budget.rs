use jiff::Timestamp;
use sqlx::{PgConnection, Postgres, Transaction};
use uuid::Uuid;

use super::cost_control::{CostError, to_db};

pub(crate) async fn admission_paused(
    connection: &mut PgConnection,
    org: &str,
    project: &str,
    goal: &str,
) -> Result<bool, sqlx::Error> {
    let project = match Uuid::parse_str(project) {
        Ok(project) => project,
        Err(_) => return Ok(false),
    };
    sqlx::query_scalar::<_, bool>(
        "SELECT true FROM factory_goal_budget_states
         WHERE org_id=$1 AND project_id=$2 AND goal_id=$3 AND status='needs_owner' FOR SHARE",
    )
    .bind(org).bind(project).bind(goal).fetch_optional(connection).await
    .map(|state| state.is_some())
}

pub(super) async fn pause(
    tx: &mut Transaction<'_, Postgres>,
    org: &str,
    project: Uuid,
    budget: Uuid,
    approval: Uuid,
    item: &str,
) -> Result<(), CostError> {
    sqlx::query(
        "INSERT INTO factory_goal_budget_states AS state
         (org_id,project_id,goal_id,status,approval_id,blocked_work_item_id)
         SELECT org_id,project_id,goal_id,'needs_owner',$4,$5 FROM factory_cost_budgets
         WHERE org_id=$1 AND project_id=$2 AND id=$3 AND goal_id IS NOT NULL
         ON CONFLICT (org_id,project_id,goal_id) DO UPDATE
         SET status='needs_owner',approval_id=EXCLUDED.approval_id,
             blocked_work_item_id=EXCLUDED.blocked_work_item_id,updated_at=statement_timestamp()
         WHERE state.status='active' OR EXISTS (
           SELECT 1 FROM factory_cost_approvals a WHERE a.id=state.approval_id
             AND (a.consumed_at IS NOT NULL OR a.status NOT IN ('pending','approved')
                  OR a.expires_at<=statement_timestamp()))",
    ).bind(org).bind(project).bind(budget).bind(approval).bind(item).execute(&mut **tx).await?;
    Ok(())
}

pub(super) async fn resume(
    tx: &mut Transaction<'_, Postgres>,
    org: &str,
    project: Uuid,
    approvals: &[Uuid],
    at: Timestamp,
) -> Result<(), CostError> {
    if approvals.is_empty() {
        return Ok(());
    }
    sqlx::query(
        "UPDATE factory_goal_budget_states g SET status='active',updated_at=$4
         WHERE g.org_id=$1 AND g.project_id=$2 AND g.status='needs_owner'
           AND EXISTS (SELECT 1 FROM factory_cost_approvals a JOIN factory_cost_budgets b ON b.id=a.budget_id
                       WHERE a.id=ANY($3) AND b.goal_id=g.goal_id)
           AND NOT EXISTS (SELECT 1 FROM factory_cost_approvals a JOIN factory_cost_budgets b ON b.id=a.budget_id
                           WHERE a.org_id=$1 AND a.project_id=$2 AND b.goal_id=g.goal_id
                             AND a.status IN ('pending','approved') AND a.consumed_at IS NULL AND a.expires_at>$4)",
    ).bind(org).bind(project).bind(approvals).bind(to_db(at)?).execute(&mut **tx).await?;
    Ok(())
}
