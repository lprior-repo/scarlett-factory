use jiff::Timestamp;
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use super::cost_control::{
    CostError, DispatchCostContext, Unit, dispatch_context, ensure_attempt_grant_in, installed,
    matching_budgets, to_db, usage, valid_text,
};
use super::work_item_funding::AttemptIdentity;

pub async fn reserve_provider_call_in(
    tx: &mut Transaction<'_, Postgres>,
    ticket_id: &str,
    identity: &AttemptIdentity,
    call_number: i64,
    max_microusd: i64,
    at: Timestamp,
) -> Result<(), CostError> {
    if max_microusd <= 0 || call_number <= 0 || !valid_text(ticket_id, 256) {
        return Err(CostError::InvalidInput);
    }
    if !installed(tx).await? {
        return Ok(());
    }
    let Some((project_id, tier, role, _, provider, model, _)) = dispatch_context(tx, identity).await? else {
        return Ok(());
    };
    if identity.factory_project_id != project_id.to_string() { return Err(CostError::InvalidInput); }
    let owner = super::cost_approvals::lock_project(tx,&identity.org_id,project_id).await?;
    let context = DispatchCostContext {
        project_id, role: &role, tier: &tier, requested_by: &role, owner_id: &owner,
        approval_id: Uuid::nil(), provider: &provider, model: &model, grant_microusd: max_microusd, at,
    };
    let mut budgets = matching_budgets(tx,identity,context).await?;
    authorize_call(tx,identity,context,&mut budgets).await?;
    for budget in budgets {
        let amount = if budget.unit == Unit::Money { max_microusd } else { 1 };

        if budget.unit == Unit::Money {
            ensure_attempt_grant_in(tx, identity, budget, max_microusd).await?;
            let changed = sqlx::query(
                "UPDATE factory_cost_attempt_grants SET remaining=remaining-$5 \
                 WHERE budget_id=$1 AND pending_start_id=$2::uuid AND work_item_generation=$3 \
                   AND attempt_ordinal=$4 AND period_from=$6 AND period_to=$7 AND remaining>=$5",
            )
            .bind(budget.id)
            .bind(&identity.pending_start_id)
            .bind(identity.work_item_generation)
            .bind(identity.attempt_ordinal)
            .bind(max_microusd)
            .bind(to_db(budget.period_from)?)
            .bind(to_db(budget.period_to)?)
            .execute(&mut **tx)
            .await?
            .rows_affected();
            if changed != 1 {
                return Err(CostError::LimitExceeded);
            }
        }
        sqlx::query(
            "INSERT INTO factory_cost_calls \
             (id,budget_id,pending_start_id,work_item_generation,attempt_ordinal,call_number,org_id,project_id,role,tier,requested_at,expires_at,cap,state,external_reference) \
             VALUES ($1,$2,$3::uuid,$4,$5,$6,$7,$8,$9,$10,$11,$11+interval '7 days',$12,'reserved',$13)",
        )
        .bind(Uuid::new_v4())
        .bind(budget.id)
        .bind(&identity.pending_start_id)
        .bind(identity.work_item_generation)
        .bind(identity.attempt_ordinal)
        .bind(call_number)
        .bind(&identity.org_id)
        .bind(project_id)
        .bind(&role)
        .bind(&tier)
        .bind(to_db(at)?)
        .bind(amount)
        .bind(ticket_id)
        .execute(&mut **tx)
        .await?;
    }
    Ok(())
}

async fn authorize_call(
    tx: &mut Transaction<'_, Postgres>, identity: &AttemptIdentity, context: DispatchCostContext<'_>,
    budgets: &mut [super::cost_control::MatchingBudget],
) -> Result<(), CostError> {
    let org = &identity.org_id;
    let project = context.project_id;
    let pending = Uuid::parse_str(&identity.pending_start_id).map_err(|_| CostError::InvalidInput)?;
    let at = to_db(context.at)?;
    if let Some((_,start,status)) = super::cost_goal_budget::blocker(tx,org,project,&identity.work_item_id,context.at).await?
        && (start != Some(pending) || status != "approved")
    {
        return Err(CostError::LimitExceeded);
    }
    let mut approved = Vec::new();
    for budget in budgets {
        let amount = if budget.unit==Unit::Calls { 1 } else { context.grant_microusd };
        if budget.unit==Unit::Money {
            let remaining: Option<i64> = sqlx::query_scalar("SELECT remaining FROM factory_cost_attempt_grants
                WHERE budget_id=$1 AND pending_start_id=$2 AND work_item_generation=$3 AND attempt_ordinal=$4
                  AND period_from=$5 AND period_to=$6 FOR UPDATE")
                .bind(budget.id).bind(pending).bind(identity.work_item_generation).bind(identity.attempt_ordinal)
                .bind(to_db(budget.period_from)?).bind(to_db(budget.period_to)?).fetch_optional(&mut **tx).await?;
            if let Some(remaining) = remaining {
                if remaining < amount { return Err(CostError::LimitExceeded); }
                continue;
            }
        }
        let current = usage(tx,*budget).await?;
        let spent = current.spent.checked_add(current.reserved).ok_or(CostError::EnforcementUnavailable)?;
        let needed = spent.checked_add(amount).ok_or(CostError::EnforcementUnavailable)?;
        if needed <= budget.limit { continue; }
        let grant: Option<(Uuid,bool)> = sqlx::query_as("SELECT a.id,a.provider_call FROM factory_cost_approvals a
            WHERE a.org_id=$1 AND a.project_id=$2 AND a.budget_id=$3 AND a.pending_start_id=$4
             AND a.status='approved' AND a.current_limit=$5 AND a.requested_limit>=$6
             AND a.provider=$7 AND a.model=$8 AND a.grant_microusd>=$9 AND a.blocked_work_item_ids ? $10
             AND ((a.provider_call AND a.consumed_at IS NULL AND a.expires_at>$11) OR
              (NOT a.provider_call AND EXISTS (SELECT FROM factory_cost_approval_consumptions c
                WHERE c.approval_id=a.id AND c.pending_start_id=$4 AND c.budget_id=$3 AND c.work_item_generation=$12
                  AND c.attempt_ordinal=$13 AND c.consumed_at>=$14) AND NOT EXISTS (
                  SELECT FROM factory_cost_calls f WHERE f.org_id=$1 AND f.project_id=$2 AND f.budget_id=$3
                    AND f.pending_start_id=$4 AND f.work_item_generation=$12 AND f.attempt_ordinal=$13)))
             ORDER BY a.created_at DESC LIMIT 1 FOR UPDATE OF a")
            .bind(org).bind(project).bind(budget.id).bind(pending).bind(budget.limit).bind(needed)
            .bind(context.provider).bind(context.model).bind(context.grant_microusd).bind(&identity.work_item_id)
            .bind(at).bind(identity.work_item_generation).bind(identity.attempt_ordinal).bind(to_db(budget.period_from)?)
            .fetch_optional(&mut **tx).await?;
        if let Some((id,provider)) = grant {
            if provider { approved.push(id); }
            budget.limit = needed;
            continue;
        }
        let Some((_,Some(_))) = super::cost_nodes::item_scope(tx,org,project,&identity.work_item_id).await? else {
            return Err(CostError::LimitExceeded);
        };
        super::cost_approvals::retire_stale_approvals(tx,org,project,Some(budget.id),pending,at).await?;
        let id: Uuid = sqlx::query_scalar("INSERT INTO factory_cost_approvals
            (id,org_id,project_id,budget_id,owner_id,requested_by,current_limit,requested_limit,spent,
             blocked_work_item_ids,reason,pending_start_id,created_at,expires_at,provider,model,grant_microusd,provider_call)
            VALUES(gen_random_uuid(),$1,$2,$3,$4,$5,$6,$7,$8,$9,'provider call exceeds budget',$10,$11,
                   $11+interval '15 minutes',$12,$13,$14,true)
            ON CONFLICT (org_id,project_id,budget_id,pending_start_id) WHERE status='pending' AND pending_start_id IS NOT NULL
            DO UPDATE SET spent=EXCLUDED.spent,requested_limit=EXCLUDED.requested_limit,revision=factory_cost_approvals.revision+1 RETURNING id")
            .bind(org).bind(project).bind(budget.id).bind(context.owner_id).bind(context.requested_by)
            .bind(budget.limit).bind(needed).bind(spent).bind(serde_json::json!([identity.work_item_id]))
            .bind(pending).bind(at).bind(context.provider).bind(context.model).bind(context.grant_microusd)
            .fetch_one(&mut **tx).await?;
        super::cost_goal_budget::pause(tx,org,project,budget.id,id,&identity.work_item_id).await?;
        super::cost_approvals::bump_project(tx,org,project).await?;
        return Err(CostError::LimitExceeded);
    }
    if !approved.is_empty() {
        sqlx::query("UPDATE factory_cost_approvals SET consumed_at=$4,revision=revision+1
             WHERE org_id=$1 AND project_id=$2 AND id=ANY($3) AND consumed_at IS NULL")
            .bind(org).bind(project).bind(&approved).bind(at).execute(&mut **tx).await?;
        super::cost_goal_budget::resume(tx,org,project,&approved,context.at).await?;
    }
    Ok(())
}

pub async fn settle_provider_call_in(
    tx: &mut Transaction<'_, Postgres>,
    identity: &AttemptIdentity,
    ticket_id: &str,
    actual_microusd: i64,
    attempt_active: bool,
) -> Result<(), CostError> {
    if actual_microusd < 0 || !valid_text(ticket_id, 256) {
        return Err(CostError::InvalidInput);
    }
    if !installed(tx).await? {
        return Ok(());
    }
    let project = Uuid::parse_str(&identity.factory_project_id).map_err(|_| CostError::InvalidInput)?;
    settle_call_count_in(tx, &identity.org_id, project, ticket_id).await?;
    let rows = sqlx::query_as::<_, (Uuid, i64)>(
        "SELECT c.id,c.cap FROM factory_cost_calls c JOIN factory_cost_budgets b ON b.id=c.budget_id \
         WHERE c.external_reference=$1 AND c.org_id=$2 AND c.project_id=$3 \
         AND c.state IN ('reserved','expired') AND b.unit='microUsd' FOR UPDATE OF c",
    )
    .bind(ticket_id)
    .bind(&identity.org_id)
    .bind(project)
    .fetch_all(&mut **tx)
    .await?;
    for (id, cap) in rows {
        let refund = cap.saturating_sub(actual_microusd);
        if attempt_active && refund > 0 {
            sqlx::query(
                "UPDATE factory_cost_attempt_grants g SET remaining=g.remaining+$2 \
                 FROM factory_cost_calls c WHERE c.id=$1 AND c.org_id=$3 AND c.project_id=$4 \
                   AND g.budget_id=c.budget_id \
                   AND g.pending_start_id=c.pending_start_id AND g.work_item_generation=c.work_item_generation \
                   AND g.attempt_ordinal=c.attempt_ordinal AND g.period_from<=c.requested_at AND g.period_to>c.requested_at",
            )
            .bind(id)
            .bind(refund)
            .bind(&identity.org_id)
            .bind(project)
            .execute(&mut **tx)
            .await?;
        }
        sqlx::query(
            "UPDATE factory_cost_calls SET state='settled',actual=$2,actual_at=clock_timestamp(),settled_at=clock_timestamp() \
             WHERE id=$1 AND org_id=$3 AND project_id=$4 AND state IN ('reserved','expired')",
        )
        .bind(id)
        .bind(actual_microusd)
        .bind(&identity.org_id)
        .bind(project)
        .execute(&mut **tx)
        .await?;
    }
    Ok(())
}

pub async fn mark_provider_call_unknown_in(
    tx: &mut Transaction<'_, Postgres>,
    identity: &AttemptIdentity,
    ticket_id: &str,
) -> Result<(), CostError> {
    if !valid_text(ticket_id, 256) {
        return Err(CostError::InvalidInput);
    }
    if !installed(tx).await? {
        return Ok(());
    }
    let project = Uuid::parse_str(&identity.factory_project_id).map_err(|_| CostError::InvalidInput)?;
    settle_call_count_in(tx, &identity.org_id, project, ticket_id).await?;
    sqlx::query(
        "UPDATE factory_cost_calls SET state='expired',actual_at=clock_timestamp() \
         WHERE external_reference=$1 AND org_id=$2 AND project_id=$3 AND state='reserved'",
    )
    .bind(ticket_id)
    .bind(&identity.org_id)
    .bind(project)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

async fn settle_call_count_in(
    tx: &mut Transaction<'_, Postgres>,
    org: &str,
    project: Uuid,
    ticket_id: &str,
) -> Result<(), CostError> {
    sqlx::query(
        "UPDATE factory_cost_calls c SET state='settled',actual=1, \
         actual_at=clock_timestamp(),settled_at=clock_timestamp() \
         FROM factory_cost_budgets b WHERE c.budget_id=b.id AND c.org_id=b.org_id \
         AND (c.project_id=b.project_id OR b.owner_scope) AND c.external_reference=$1 \
         AND c.org_id=$2 AND c.project_id=$3 AND c.state IN ('reserved','expired') AND b.unit='calls'",
    )
    .bind(ticket_id)
    .bind(org)
    .bind(project)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

pub async fn release_attempt_grant_in(
    tx: &mut Transaction<'_, Postgres>,
    pending_start_id: &str,
    generation: i64,
    ordinal: i64,
    remaining_microusd: i64,
) -> Result<(), CostError> {
    if !installed(tx).await? {
        return Ok(());
    }
    sqlx::query(
        "UPDATE factory_cost_attempt_grants SET remaining=0 \
         WHERE pending_start_id=$1::uuid AND work_item_generation=$2 AND attempt_ordinal=$3",
    )
    .bind(pending_start_id)
    .bind(generation)
    .bind(ordinal)
    .execute(&mut **tx)
    .await?;
    let _ = remaining_microusd;
    Ok(())
}
