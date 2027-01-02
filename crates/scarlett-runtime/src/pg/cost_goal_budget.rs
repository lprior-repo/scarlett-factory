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

pub(super) async fn blocker(
    tx: &mut Transaction<'_, Postgres>, org: &str, project: Uuid, item: &str, at: Timestamp,
) -> Result<Option<(Uuid, Option<Uuid>, String)>, CostError> {
    let Some((_,Some(goal))) = super::cost_nodes::item_scope(tx,org,project,item).await? else { return Ok(None); };
    Ok(sqlx::query_as("SELECT a.id,a.pending_start_id,a.status FROM factory_goal_budget_states g
        JOIN factory_cost_approvals a ON a.org_id=g.org_id AND a.project_id=g.project_id AND a.id=g.approval_id
        WHERE g.org_id=$1 AND g.project_id=$2 AND g.goal_id=$3 AND g.status='needs_owner'
          AND a.status IN ('pending','approved') AND a.expires_at>$4 AND a.consumed_at IS NULL")
        .bind(org).bind(project).bind(goal).bind(to_db(at)?).fetch_optional(&mut **tx).await?)
}
pub(super) async fn pause(
    tx: &mut Transaction<'_, Postgres>,
    org: &str,
    project: Uuid,
    budget: Uuid,
    approval: Uuid,
    item: &str,
) -> Result<(), CostError> {
    let Some((_,Some(goal))) = super::cost_nodes::item_scope(tx,org,project,item).await? else { return Ok(()); };
    sqlx::query("UPDATE factory_cost_approvals SET blocked_goal_id=$5
        WHERE org_id=$1 AND project_id=$2 AND budget_id=$3 AND id=$4")
        .bind(org).bind(project).bind(budget).bind(approval).bind(&goal).execute(&mut **tx).await?;
    sqlx::query(
        "INSERT INTO factory_goal_budget_states AS state
         (org_id,project_id,goal_id,status,approval_id,blocked_work_item_id)
         VALUES ($1,$2,$3,'needs_owner',$4,$5)
         ON CONFLICT (org_id,project_id,goal_id) DO UPDATE
         SET status='needs_owner',approval_id=EXCLUDED.approval_id,
             blocked_work_item_id=EXCLUDED.blocked_work_item_id,updated_at=statement_timestamp()",
    ).bind(org).bind(project).bind(goal).bind(approval).bind(item).execute(&mut **tx).await?;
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
           AND g.approval_id=ANY($3)",
    ).bind(org).bind(project).bind(approvals).bind(to_db(at)?).execute(&mut **tx).await?;
    Ok(())
}
