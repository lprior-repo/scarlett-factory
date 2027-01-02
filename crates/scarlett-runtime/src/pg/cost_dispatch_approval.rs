use sqlx::{Postgres, Transaction, types::chrono::{DateTime, Utc}};
use uuid::Uuid;

use super::cost_approvals::{
    CostApproval, approval_dto, bump_project, lock_approval, lock_project, retire_stale_approvals,
};
use super::cost_control::{
    CostError, DispatchCostContext, MatchingBudget, Unit,
    authorize_dispatch_with_approvals_in, installed, matching_budgets, usage,
};
use super::work_item_funding::AttemptIdentity;
use super::cost_goal_budget;

const REASON: &str = "dispatch exceeds the approved cost budget";

#[derive(Clone, Debug)]
pub enum DispatchAuthorization {
    Authorized,
    ApprovalRequired(CostApproval),
}

struct RequiredBudget {
    budget: MatchingBudget,
    required: i64,
    spent: Option<i64>,
}

#[derive(sqlx::FromRow)]
struct ApprovalSlot {
    id: Uuid,
    current_limit: i64,
    requested_limit: i64,
    status: String,
    provider: String,
    model: String,
    grant_microusd: i64,
    blocked_work_item_ids: serde_json::Value,
}

enum Plan {
    Consume(Uuid),
    Request(Option<ApprovalSlot>),
}

fn database_json(error: serde_json::Error) -> CostError {
    CostError::Database(sqlx::Error::Decode(Box::new(error)))
}

fn to_db(value: jiff::Timestamp) -> Result<DateTime<Utc>, CostError> {
    let nanos = u32::try_from(value.subsec_nanosecond()).map_err(|_| CostError::InvalidInput)?;
    DateTime::from_timestamp(value.as_second(), nanos).ok_or(CostError::InvalidInput)
}

fn validate(identity: &AttemptIdentity, context: DispatchCostContext<'_>) -> Result<(Uuid, Uuid), CostError> {
    identity.validate().map_err(|_| CostError::InvalidInput)?;
    let project = Uuid::parse_str(&identity.factory_project_id).map_err(|_| CostError::InvalidInput)?;
    let pending = Uuid::parse_str(&identity.pending_start_id).map_err(|_| CostError::InvalidInput)?;
    let valid = |value: &str| {
        !value.trim().is_empty() && value.len() <= 256 && !value.chars().any(char::is_control)
    };
    if project != context.project_id
        || context.grant_microusd <= 0
        || !valid(context.provider)
        || !valid(context.model)
        || !valid(context.requested_by)
        || !valid(context.owner_id)
        || !matches!(context.tier, "cheap" | "mid" | "smart")
    {
        return Err(CostError::InvalidInput);
    }
    Ok((project, pending))
}

async fn check_existing_context(
    tx: &mut Transaction<'_, Postgres>,
    identity: &AttemptIdentity,
    context: DispatchCostContext<'_>,
    pending: Uuid,
) -> Result<bool, CostError> {
    let row = sqlx::query_as::<_, (String, Uuid, String, String, String, String, i64)>(
        "SELECT org_id,project_id,work_item_id,tier,provider,model,grant_microusd \
         FROM factory_cost_dispatch_context \
         WHERE pending_start_id=$1 AND work_item_generation=$2 AND attempt_ordinal=$3",
    )
    .bind(pending)
    .bind(identity.work_item_generation)
    .bind(identity.attempt_ordinal)
    .fetch_optional(&mut **tx)
    .await?;
    let Some((org, project, work_item, tier, provider, model, grant)) = row else {
        return Ok(false);
    };
    if org == identity.org_id
        && project == context.project_id
        && work_item == identity.work_item_id
        && tier == context.tier
        && provider == context.provider
        && model == context.model
        && grant == context.grant_microusd
    {
        Ok(true)
    } else {
        Err(CostError::InvalidInput)
    }
}

async fn required_budgets(
    tx: &mut Transaction<'_, Postgres>,
    identity: &AttemptIdentity,
    context: DispatchCostContext<'_>,
) -> Result<Vec<RequiredBudget>, CostError> {
    let budgets = matching_budgets(tx, identity, context).await?;
    let mut required = Vec::with_capacity(budgets.len());
    for budget in budgets {
        let current = usage(tx, budget).await?;
        let amount = if budget.unit == Unit::Money { context.grant_microusd } else { 1 };
        let needed = current.spent.saturating_add(current.reserved).saturating_add(amount);
        let spent = (current.unknown == 0).then_some(current.spent.saturating_add(current.reserved));
        if needed > budget.limit {
            required.push(RequiredBudget { budget, required: needed, spent });
        }
    }
    Ok(required)
}

async fn approval_slots(
    tx: &mut Transaction<'_, Postgres>,
    identity: &AttemptIdentity,
    context: DispatchCostContext<'_>,
    pending: Uuid,
    budget: Uuid,
) -> Result<Vec<ApprovalSlot>, CostError> {
    Ok(sqlx::query_as::<_, ApprovalSlot>(
        "SELECT a.id,a.current_limit,a.requested_limit,a.status,a.provider,a.model,a.grant_microusd,\
         a.blocked_work_item_ids FROM factory_cost_approvals a \
         JOIN factory_cost_budgets b ON b.id=a.budget_id \
         WHERE a.org_id=$1 AND a.project_id=$2 AND a.pending_start_id=$3 AND a.budget_id=$4 \
           AND a.consumed_at IS NULL AND a.status IN ('pending','approved') AND a.expires_at>$5 \
           AND b.org_id=$1 AND (b.project_id=$2 OR (b.owner_scope AND b.owner_id=a.owner_id)) AND b.tier=$6 \
         ORDER BY a.created_at DESC,a.id DESC FOR UPDATE OF a",
    )
    .bind(&identity.org_id)
    .bind(context.project_id)
    .bind(pending)
    .bind(budget)
    .bind(to_db(context.at)?)
    .bind(context.tier)
    .fetch_all(&mut **tx)
    .await?)
}

fn matches_dispatch(
    slot: &ApprovalSlot,
    identity: &AttemptIdentity,
    context: DispatchCostContext<'_>,
    required: &RequiredBudget,
) -> Result<bool, CostError> {
    if slot.status != "approved"
        || slot.provider != context.provider
        || slot.model != context.model
        || slot.grant_microusd < context.grant_microusd
        || slot.requested_limit < required.required
        || slot.current_limit != required.budget.limit
    {
        return Ok(false);
    }
    let work_items: Vec<String> = serde_json::from_value(slot.blocked_work_item_ids.clone()).map_err(database_json)?;
    Ok(work_items.iter().any(|item| item == &identity.work_item_id))
}

async fn request_budget(
    tx: &mut Transaction<'_, Postgres>,
    identity: &AttemptIdentity,
    context: DispatchCostContext<'_>,
    project: Uuid,
    pending: Uuid,
    owner: &str,
    required: &RequiredBudget,
    existing: Option<ApprovalSlot>,
) -> Result<CostApproval, CostError> {
    let requested_limit = super::cost_control::approval_target(required.budget.limit, required.required);
    let reusable = existing.as_ref().is_some_and(|slot| {
        slot.provider == context.provider
            && slot.model == context.model
            && slot.grant_microusd >= context.grant_microusd
            && slot.requested_limit >= requested_limit
            && slot.current_limit == required.budget.limit
    });
    let id = if reusable {
        existing.map(|slot| slot.id).ok_or(CostError::NotFound)?
    } else {
        let expires_at = context.at.checked_add(jiff::Span::new().minutes(15)).map_err(|_| CostError::InvalidInput)?;
        if let Some(existing) = existing {
            sqlx::query_scalar::<_, Uuid>(
                "UPDATE factory_cost_approvals SET current_limit=$5,provider=$6,model=$7,grant_microusd=$8,\
                 requested_limit=$9,spent=$10,revision=revision+1,created_at=$11,expires_at=$12 \
                 WHERE id=$1 AND org_id=$2 AND project_id=$3 AND budget_id=$4 AND status='pending' RETURNING id",
            )
            .bind(existing.id).bind(&identity.org_id).bind(project).bind(required.budget.id)
            .bind(required.budget.limit).bind(context.provider).bind(context.model)
            .bind(context.grant_microusd).bind(requested_limit).bind(required.spent)
            .bind(to_db(context.at)?).bind(to_db(expires_at)?)
            .fetch_one(&mut **tx).await?
        } else {
            sqlx::query_scalar::<_, Uuid>(
                "INSERT INTO factory_cost_approvals \
                 (id,org_id,project_id,budget_id,owner_id,requested_by,current_limit,requested_limit,spent,blocked_work_item_ids,reason,pending_start_id,created_at,expires_at,provider,model,grant_microusd) \
                 VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,$17) RETURNING id",
            )
            .bind(Uuid::new_v4()).bind(&identity.org_id).bind(project).bind(required.budget.id)
            .bind(owner).bind(context.requested_by).bind(required.budget.limit).bind(requested_limit)
            .bind(required.spent).bind(serde_json::to_value([&identity.work_item_id]).map_err(database_json)?)
            .bind(REASON).bind(pending).bind(to_db(context.at)?).bind(to_db(expires_at)?)
            .bind(context.provider).bind(context.model).bind(context.grant_microusd)
            .fetch_one(&mut **tx).await?
        }
    };
    cost_goal_budget::pause(tx, &identity.org_id, project, required.budget.id, id, &identity.work_item_id).await?;
    bump_project(tx, &identity.org_id, project).await?;
    approval_dto(lock_approval(tx, &identity.org_id, project, id).await?, context.at)
}

struct PlannedDispatch {
    project: Uuid,
    pending: Uuid,
    owner: String,
    required: Vec<RequiredBudget>,
    plans: Vec<Plan>,
}

enum Planned {
    Skip,
    Ready(PlannedDispatch),
    Blocked(Uuid),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DispatchDecision {
    Skipped,
    Authorized(Vec<Uuid>),
    ApprovalRequired,
}

async fn plan_dispatch(
    tx: &mut Transaction<'_, Postgres>,
    identity: &AttemptIdentity,
    context: DispatchCostContext<'_>,
) -> Result<Planned, CostError> {
    if !installed(tx).await? {
        return Ok(Planned::Skip);
    }
    let (project, pending) = validate(identity, context)?;
    let owner = lock_project(tx, &identity.org_id, project).await?;
    if check_existing_context(tx, identity, context, pending).await? {
        return Ok(Planned::Skip);
    }
    if owner != context.owner_id {
        return Err(CostError::NotOwner);
    }
    retire_stale_approvals(
        tx,
        &identity.org_id,
        project,
        None,
        pending,
        to_db(context.at)?,
    )
    .await?;
    if let Some((id, start, _)) = cost_goal_budget::blocker(tx,&identity.org_id,project,&identity.work_item_id,context.at).await?
        && start != Some(pending)
    {
        return Ok(Planned::Blocked(id));
    }
    let required = required_budgets(tx, identity, context).await?;
    let mut plans = Vec::with_capacity(required.len());
    for required_budget in &required {
        let slots = approval_slots(tx, identity, context, pending, required_budget.budget.id).await?;
        let mut approved = None;
        for slot in &slots {
            if matches_dispatch(slot, identity, context, required_budget)? {
                approved = Some(slot.id);
                break;
            }
        }
        if let Some(id) = approved {
            plans.push(Plan::Consume(id));
        } else {
            plans.push(Plan::Request(slots.into_iter().find(|slot| slot.status == "pending")));
        }
    }
    Ok(Planned::Ready(PlannedDispatch { project, pending, owner, required, plans }))
}

pub async fn decide_dispatch_in(
    tx: &mut Transaction<'_, Postgres>,
    identity: &AttemptIdentity,
    context: DispatchCostContext<'_>,
) -> Result<DispatchDecision, CostError> {
    let planned = match plan_dispatch(tx,identity,context).await? {
        Planned::Skip => return Ok(DispatchDecision::Skipped),
        Planned::Blocked(_) => return Ok(DispatchDecision::ApprovalRequired),
        Planned::Ready(planned) => planned,
    };
    let mut approvals = Vec::with_capacity(planned.plans.len());
    for plan in &planned.plans {
        match plan {
            Plan::Consume(id) => approvals.push(*id),
            Plan::Request(_) => return Ok(DispatchDecision::ApprovalRequired),
        }
    }
    Ok(DispatchDecision::Authorized(approvals))
}

pub async fn execute_dispatch_in(
    tx: &mut Transaction<'_, Postgres>,
    identity: &AttemptIdentity,
    context: DispatchCostContext<'_>,
    approvals: &[Uuid],
) -> Result<(), CostError> {
    let mut consumed = Vec::with_capacity(approvals.len());
    for id in approvals {
        let mut approval_context = context;
        approval_context.approval_id = *id;
        let approval = super::cost_control::consume_approval(tx, identity, approval_context)
            .await?
            .ok_or(CostError::NotFound)?;
        consumed.push(approval);
    }
    authorize_dispatch_with_approvals_in(tx, identity, context, consumed).await?;
    cost_goal_budget::resume(tx, &identity.org_id, context.project_id, approvals, context.at).await?;
    Ok(())
}

pub async fn request_dispatch_approval_in(
    tx: &mut Transaction<'_, Postgres>,
    identity: &AttemptIdentity,
    context: DispatchCostContext<'_>,
) -> Result<CostApproval, CostError> {
    let planned = match plan_dispatch(tx,identity,context).await? {
        Planned::Skip => return Err(CostError::NotFound),
        Planned::Blocked(id) => return approval_dto(lock_approval(tx,&identity.org_id,context.project_id,id).await?,context.at),
        Planned::Ready(planned) => planned,
    };
    let mut first = None;
    for (required_budget, plan) in planned.required.iter().zip(planned.plans) {
        let Plan::Request(existing) = plan else { continue };
        if first.is_some() && existing.is_none() { continue; }
        let decision = request_budget(
            tx,
            identity,
            context,
            planned.project,
            planned.pending,
            &planned.owner,
            required_budget,
            existing,
        )
        .await?;
        first.get_or_insert(decision);
    }
    first.ok_or(CostError::NotFound)
}

pub async fn authorize_or_request_dispatch_in(
    tx: &mut Transaction<'_, Postgres>,
    identity: &AttemptIdentity,
    context: DispatchCostContext<'_>,
) -> Result<DispatchAuthorization, CostError> {
    match decide_dispatch_in(tx, identity, context).await? {
        DispatchDecision::Skipped => Ok(DispatchAuthorization::Authorized),
        DispatchDecision::Authorized(approvals) => {
            execute_dispatch_in(tx, identity, context, &approvals).await?;
            Ok(DispatchAuthorization::Authorized)
        }
        DispatchDecision::ApprovalRequired => Ok(DispatchAuthorization::ApprovalRequired(
            request_dispatch_approval_in(tx, identity, context).await?,
        )),
    }
}
