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
    let budgets = matching_budgets(tx, identity, DispatchCostContext {
        project_id,
        role: &role,
        tier: &tier,
        requested_by: "",
        owner_id: "",
        approval_id: Uuid::nil(),
        provider: &provider,
        model: &model,
        grant_microusd: 0,
        at,
    }).await?;
    for budget in budgets {
        let amount = if budget.unit == Unit::Money { max_microusd } else { 1 };
        if budget.unit == Unit::Calls {
            let current = usage(tx, budget).await?;
            if current.spent.saturating_add(current.reserved).saturating_add(1) > budget.limit {
                return Err(CostError::LimitExceeded);
            }
        }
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
         AND c.project_id=b.project_id AND c.external_reference=$1 \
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
