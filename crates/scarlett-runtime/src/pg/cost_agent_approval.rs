use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use super::cost_agent_calls::AgentCallCostContext;
use super::cost_approvals::bump_project;
use super::cost_control::{CostError, MatchingBudget, to_db};
use super::{cost_goal_budget, work_item_funding::FundingError};

pub(super) struct Scope {
    pub(super) item: String,
    pub(super) goal: Option<String>,
}

pub(super) async fn require_unblocked(
    tx: &mut Transaction<'_, Postgres>,
    context: AgentCallCostContext<'_>,
    call_id: Uuid,
    scope: &Scope,
) -> Result<(), FundingError> {
    let paused: Option<Uuid> = sqlx::query_scalar(
        "SELECT g.approval_id FROM factory_goal_budget_states g JOIN factory_cost_approvals a ON a.id=g.approval_id
         WHERE g.org_id=$1 AND g.project_id=$2 AND g.goal_id=$3 AND g.status='needs_owner'
           AND a.status IN ('pending','approved') AND a.consumed_at IS NULL AND a.expires_at>$5
           AND a.agent_call_id IS DISTINCT FROM $4",
    ).bind(context.org_id).bind(context.project_id).bind(&scope.goal).bind(call_id)
        .bind(to_db(context.at)?).fetch_optional(&mut **tx).await?;
    if let Some(approval_id) = paused {
        return Err(FundingError::AgentGoalApprovalRequired { call_id, approval_id });
    }
    Ok(())
}

pub(super) async fn scope(
    tx: &mut Transaction<'_, Postgres>,
    context: AgentCallCostContext<'_>,
) -> Result<Option<Scope>, CostError> {
    let row: Option<(String, Option<String>)> = sqlx::query_as(
        "SELECT coalesce(b.work_item_id,r.work_item_id),nullif(b.metadata->>'objectiveId','') FROM factory_open_runs r
         LEFT JOIN factory_board_items b ON b.org_id=r.org_id AND b.factory_project_id=r.factory_project_id
           AND (b.work_item_id=r.work_item_id OR b.id::text=r.work_item_id)
         WHERE r.org_id=$1 AND r.factory_project_id=$2::uuid::text AND r.kickoff_id=$3
         ORDER BY (b.id::text=r.work_item_id) DESC,b.id LIMIT 1",
    ).bind(context.org_id).bind(context.project_id).bind(context.run_id)
        .fetch_optional(&mut **tx).await?;
    Ok(row.map(|(item, goal)| Scope { item, goal }))
}

#[derive(sqlx::FromRow)]
struct Slot {
    id: Uuid,
    status: String,
    requested_limit: i64,
    current_limit: i64,
    grant_microusd: i64,
    provider: String,
    model: String,
    requested_by: String,
    blocked_work_item_ids: serde_json::Value,
}

pub(super) async fn check(
    tx: &mut Transaction<'_, Postgres>,
    context: AgentCallCostContext<'_>,
    call_id: Uuid,
    scope: &Scope,
    owner: &str,
    budget: MatchingBudget,
    spent: i64,
    required: i64,
    amount: i64,
) -> Result<Option<Uuid>, FundingError> {
    let record = (context, call_id, scope, budget.id);
    let at = to_db(context.at)?;
    let slot: Option<Slot> = sqlx::query_as(
        "SELECT a.id,a.status,a.requested_limit,a.current_limit,a.grant_microusd,a.provider,a.model,
                a.requested_by,a.blocked_work_item_ids
         FROM factory_cost_approvals a JOIN factory_cost_budgets b ON b.id=a.budget_id
         WHERE a.org_id=$1 AND a.project_id=$2 AND a.agent_call_id=$3 AND a.blocked_goal_id IS NOT DISTINCT FROM $4 AND a.budget_id=$5
           AND a.status IN ('pending','approved') AND a.consumed_at IS NULL AND a.expires_at>$6
         ORDER BY a.created_at DESC,a.id DESC LIMIT 1 FOR UPDATE OF a",
    ).bind(context.org_id).bind(context.project_id).bind(call_id).bind(&scope.goal)
        .bind(budget.id).bind(at).fetch_optional(&mut **tx).await?;
    if let Some(slot) = slot {
        if slot.grant_microusd != amount || slot.provider != context.provider
            || slot.model != context.model || slot.requested_by != context.agent_id
            || slot.blocked_work_item_ids != serde_json::json!([scope.item])
        {
            return Err(FundingError::TicketConflict);
        }
        if slot.status == "approved" && slot.current_limit == budget.limit && slot.requested_limit >= required {
            return Ok(Some(slot.id));
        }
        return Err(FundingError::AgentGoalApprovalRequired { call_id, approval_id: slot.id });
    }

    if required <= budget.limit {
        return Ok(None);
    }
    let approval_id = match request(tx, record, owner, budget.limit, spent, required, amount).await? {
        Some(id) => id,
        None => return Ok(None),
    };
    Err(FundingError::AgentGoalApprovalRequired { call_id, approval_id })
}

async fn request(
    tx: &mut Transaction<'_, Postgres>,
    (context, call_id, scope, budget): (AgentCallCostContext<'_>, Uuid, &Scope, Uuid),
    owner: &str,
    limit: i64,
    spent: i64,
    required: i64,
    amount: i64,
) -> Result<Option<Uuid>, CostError> {
    let id = sqlx::query_scalar(
        "INSERT INTO factory_cost_approvals
         (id,org_id,project_id,budget_id,owner_id,requested_by,current_limit,requested_limit,spent,
          blocked_work_item_ids,reason,agent_call_id,created_at,expires_at,provider,model,grant_microusd,blocked_goal_id)
         SELECT gen_random_uuid(),$1,$2,b.id,$3,$4,$5,$6,$7,$8,'agent call exceeds the approved goal budget',
                $9,$10,$10+interval '15 minutes',$11,$12,$13,$15
         FROM factory_cost_budgets b WHERE b.id=$14 AND b.org_id=$1 AND (b.project_id=$2 OR (b.owner_scope AND b.owner_id=$3)) RETURNING id",
    ).bind(context.org_id).bind(context.project_id).bind(owner).bind(context.agent_id)
        .bind(limit).bind(required).bind(spent).bind(serde_json::json!([scope.item]))
        .bind(call_id).bind(to_db(context.at)?).bind(context.provider).bind(context.model)
        .bind(amount).bind(budget).bind(&scope.goal).fetch_optional(&mut **tx).await?;
    if let Some(id) = id {
        cost_goal_budget::pause(tx, context.org_id, context.project_id, budget, id, &scope.item).await?;
        bump_project(tx, context.org_id, context.project_id).await?;
    }
    Ok(id)
}

pub(super) async fn consume(
    tx: &mut Transaction<'_, Postgres>,
    context: AgentCallCostContext<'_>,
    call_id: Uuid,
    approvals: &[Uuid],
) -> Result<(), CostError> {
    if approvals.is_empty() {
        return Ok(());
    }
    let affected = sqlx::query(
        "UPDATE factory_cost_approvals SET consumed_at=$5,revision=revision+1
         WHERE org_id=$1 AND project_id=$2 AND agent_call_id=$3 AND id=ANY($4)
           AND status='approved' AND consumed_at IS NULL AND expires_at>$5",
    ).bind(context.org_id).bind(context.project_id).bind(call_id)
        .bind(approvals).bind(to_db(context.at)?).execute(&mut **tx).await?.rows_affected();
    if affected != approvals.len() as u64 {
        return Err(CostError::AlreadyDecided);
    }
    cost_goal_budget::resume(tx, context.org_id, context.project_id, approvals, context.at).await
}
