use jiff::Timestamp;
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use serde_json::Value;
use sqlx::{FromRow, Postgres, Transaction, types::chrono::{DateTime, Utc}};
use uuid::Uuid;

use super::cost_control::{
    CostBudget, CostError, DispatchCostContext, MatchingBudget, Unit, get_budget, period_bounds, usage,
};
use super::work_item_funding::AttemptIdentity;

pub use super::cost_dispatch_approval::{DispatchAuthorization, authorize_or_request_dispatch_in};

const MAX_LIMIT: i64 = 100;
pub(super) const APPROVAL_COLUMNS: &str = "a.id,a.budget_id,b.goal_id,b.tier,b.unit,b.period,\
    a.current_limit,a.requested_limit,a.spent,a.blocked_work_item_ids,a.reason,\
    a.requested_by,a.status,a.revision,a.pending_start_id,a.created_at,a.expires_at,\
    a.decided_at,a.decided_by,a.consumed_at,a.provider,a.model,a.grant_microusd";

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CostApproval {
    pub approval_id: Uuid,
    pub budget_id: Uuid,
    pub goal_id: Option<String>,
    pub tier: String,
    pub unit: String,
    pub period: String,
    pub period_from: Timestamp,
    pub period_to: Timestamp,
    pub current_limit: i64,
    pub requested_limit: i64,
    pub spent: Option<i64>,
    pub blocked_work_item_ids: Vec<String>,
    pub reason: String,
    pub requested_by: String,
    pub status: String,
    pub revision: i64,
    pub created_at: Timestamp,
    pub expires_at: Timestamp,
    pub decided_at: Option<Timestamp>,
    pub decided_by: Option<String>,
    pub consumed_at: Option<Timestamp>,
    pub provider: String,
    pub model: String,
    pub grant_microusd: i64,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CostApprovalDecision {
    pub approval: CostApproval,
    pub budget: Option<CostBudget>,
}

#[derive(FromRow)]
pub(super) struct ApprovalRow {
    pub(super) id: Uuid,
    pub(super) budget_id: Uuid,
    goal_id: Option<String>,
    tier: String,
    unit: String,
    period: String,
    pub(super) current_limit: i64,
    pub(super) requested_limit: i64,
    pub(super) spent: Option<i64>,
    pub(super) blocked_work_item_ids: Value,
    pub(super) reason: String,
    pub(super) requested_by: String,
    pub(super) status: String,
    pub(super) revision: i64,
    pub(super) pending_start_id: Option<Uuid>,
    pub(super) created_at: DateTime<Utc>,
    pub(super) expires_at: DateTime<Utc>,
    pub(super) decided_at: Option<DateTime<Utc>>,
    pub(super) decided_by: Option<String>,
    pub(super) consumed_at: Option<DateTime<Utc>>,
    pub(super) provider: String,
    pub(super) model: String,
    pub(super) grant_microusd: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StoredBudget {
    id: Uuid,
    goal_id: Option<String>,
    tier: String,
    unit: String,
    period: String,
    period_from: Timestamp,
    period_to: Timestamp,
    limit_amount: i64,
    spent: Option<i64>,
    reserved: i64,
    remaining: Option<i64>,
    state: String,
    revision: i64,
    updated_at: Timestamp,
}

#[derive(Serialize, Deserialize)]
struct StoredDecision {
    approval: CostApproval,
    budget: Option<StoredBudget>,
}

#[derive(FromRow)]
struct StoredResponse {
    request_hash: String,
    response: Value,
}

fn valid_text(value: &str, max: usize) -> bool {
    !value.trim().is_empty() && value.len() <= max && !value.chars().any(char::is_control)
}

fn to_db(value: Timestamp) -> Result<DateTime<Utc>, CostError> {
    let nanos = u32::try_from(value.subsec_nanosecond()).map_err(|_| CostError::InvalidInput)?;
    DateTime::from_timestamp(value.as_second(), nanos).ok_or(CostError::InvalidInput)
}

fn from_db(value: DateTime<Utc>) -> Result<Timestamp, CostError> {
    let nanos = i32::try_from(value.timestamp_subsec_nanos()).map_err(|_| CostError::InvalidInput)?;
    Timestamp::new(value.timestamp(), nanos).map_err(|_| CostError::InvalidInput)
}

fn json_error(error: serde_json::Error) -> CostError {
    CostError::Database(sqlx::Error::Decode(Box::new(error)))
}

pub(super) fn approval_dto(row: ApprovalRow, at: Timestamp) -> Result<CostApproval, CostError> {
    let (period_from, period_to) = period_bounds(&row.period, at)?;
    let expires_at = from_db(row.expires_at)?;
    let status = if row.status == "pending" && expires_at <= at {
        "expired"
    } else {
        &row.status
    };
    Ok(CostApproval {
        approval_id: row.id,
        budget_id: row.budget_id,
        goal_id: row.goal_id,
        tier: row.tier,
        unit: row.unit,
        period: row.period,
        period_from,
        period_to,
        current_limit: row.current_limit,
        requested_limit: row.requested_limit,
        spent: row.spent,
        blocked_work_item_ids: serde_json::from_value(row.blocked_work_item_ids).map_err(json_error)?,
        reason: row.reason,
        requested_by: row.requested_by,
        status: status.to_owned(),
        revision: row.revision,
        created_at: from_db(row.created_at)?,
        expires_at,
        decided_at: row.decided_at.map(from_db).transpose()?,
        decided_by: row.decided_by,
        consumed_at: row.consumed_at.map(from_db).transpose()?,
        provider: row.provider,
        model: row.model,
        grant_microusd: row.grant_microusd,
    })
}

pub(super) async fn lock_project(tx: &mut Transaction<'_, Postgres>, org: &str, project: Uuid) -> Result<String, CostError> {
    let owner: Option<String> = sqlx::query_scalar("SELECT created_by FROM factory_projects WHERE org_id=$1 AND id=$2")
        .bind(org).bind(project).fetch_optional(&mut **tx).await?;
    let owner = owner.ok_or(CostError::NotFound)?;
    sqlx::query("INSERT INTO factory_cost_project_state (org_id,project_id) VALUES ($1,$2) ON CONFLICT DO NOTHING")
        .bind(org).bind(project).execute(&mut **tx).await?;
    sqlx::query_scalar::<_, i64>("SELECT revision FROM factory_cost_project_state WHERE org_id=$1 AND project_id=$2 FOR UPDATE")
        .bind(org).bind(project).fetch_one(&mut **tx).await?;
    Ok(owner)
}

pub(super) async fn bump_project(tx: &mut Transaction<'_, Postgres>, org: &str, project: Uuid) -> Result<(), CostError> {
    sqlx::query("UPDATE factory_cost_project_state SET revision=revision+1 WHERE org_id=$1 AND project_id=$2")
        .bind(org).bind(project).execute(&mut **tx).await?;
    Ok(())
}

pub(super) async fn retire_stale_approvals(
    tx: &mut Transaction<'_, Postgres>,
    org: &str,
    project: Uuid,
    budget: Option<Uuid>,
    pending_start: Uuid,
    at: DateTime<Utc>,
) -> Result<(), CostError> {
    let changed = sqlx::query(
        "WITH ranked AS (SELECT id,row_number() OVER (PARTITION BY budget_id \
         ORDER BY created_at DESC,id DESC) AS position FROM factory_cost_approvals \
         WHERE org_id=$1 AND project_id=$2 AND pending_start_id=$3 AND status='pending' \
           AND ($4::uuid IS NULL OR budget_id=$4)) \
         UPDATE factory_cost_approvals a SET status='expired',revision=a.revision+1 FROM ranked \
         WHERE a.id=ranked.id AND (ranked.position>1 OR a.expires_at<=$5)"
    )
    .bind(org).bind(project).bind(pending_start).bind(budget).bind(at)
    .execute(&mut **tx).await?;
    if changed.rows_affected() > 0 {
        bump_project(tx, org, project).await?;
    }
    Ok(())
}

pub(super) async fn lock_approval(tx: &mut Transaction<'_, Postgres>, org: &str, project: Uuid, id: Uuid) -> Result<ApprovalRow, CostError> {
    let sql = format!("SELECT {APPROVAL_COLUMNS} FROM factory_cost_approvals a JOIN factory_cost_budgets b ON b.id=a.budget_id \
        WHERE a.org_id=$1 AND a.project_id=$2 AND a.id=$3 AND b.org_id=$1 AND b.project_id=$2 FOR UPDATE OF a");
    sqlx::query_as(&sql).bind(org).bind(project).bind(id).fetch_optional(&mut **tx).await?.ok_or(CostError::NotFound)
}

fn authorize(row: &ApprovalRow, owner: &str, actor: &str, revision: i64, at: DateTime<Utc>) -> Result<(), CostError> {
    if actor != owner { return Err(CostError::NotOwner); }
    if actor == row.requested_by { return Err(CostError::SelfApproval); }
    if row.status != "pending" { return Err(CostError::AlreadyDecided); }
    if row.revision != revision { return Err(CostError::RevisionConflict); }
    if row.expires_at <= at { return Err(CostError::Expired); }
    if row.consumed_at.is_some() { return Err(CostError::AlreadyDecided); }
    Ok(())
}

fn validate_decision(org: &str, actor: &str, revision: i64, key: &str, hash: &str) -> Result<(), CostError> {
    if revision <= 0 || !valid_text(org, 256) || !valid_text(actor, 256) || !valid_text(key, 256) || !valid_text(hash, 256) {
        return Err(CostError::InvalidInput);
    }
    Ok(())
}

async fn load_response<T: DeserializeOwned>(tx: &mut Transaction<'_, Postgres>, org: &str, project: Uuid, operation: &str, key: &str, hash: &str) -> Result<Option<T>, CostError> {
    let saved = sqlx::query_as::<_, StoredResponse>("SELECT request_hash,response FROM factory_cost_idempotency \
        WHERE org_id=$1 AND project_id=$2 AND operation=$3 AND idempotency_key=$4")
        .bind(org).bind(project).bind(operation).bind(key).fetch_optional(&mut **tx).await?;
    match saved {
        None => Ok(None),
        Some(saved) if saved.request_hash != hash => Err(CostError::IdempotencyConflict),
        Some(saved) => serde_json::from_value(saved.response).map(Some).map_err(json_error),
    }
}

async fn store_response<T: Serialize>(tx: &mut Transaction<'_, Postgres>, org: &str, project: Uuid, operation: &str, key: &str, hash: &str, response: &T) -> Result<(), CostError> {
    let response = serde_json::to_value(response).map_err(json_error)?;
    sqlx::query("INSERT INTO factory_cost_idempotency (org_id,project_id,operation,idempotency_key,request_hash,response) VALUES ($1,$2,$3,$4,$5,$6)")
        .bind(org).bind(project).bind(operation).bind(key).bind(hash).bind(response).execute(&mut **tx).await?;
    Ok(())
}
pub async fn list_approvals(
    tx: &mut Transaction<'_, Postgres>,
    org: &str,
    project: Uuid,
    status: Option<&str>,
    before: Option<Uuid>,
    limit: i64,
) -> Result<(Vec<CostApproval>, Option<Uuid>), CostError> {
    if !(1..=MAX_LIMIT).contains(&limit) || !valid_text(org, 256)
        || status.is_some_and(|value| !matches!(value, "pending" | "approved" | "dismissed" | "expired"))
    {
        return Err(CostError::InvalidInput);
    }
    lock_project(tx, org, project).await?;
    if let Some(before) = before {
        let found: Option<i64> = sqlx::query_scalar(
            "SELECT 1 FROM factory_cost_approvals WHERE org_id=$1 AND project_id=$2 AND id=$3 \
             AND ($4::text IS NULL OR (status=$4 AND NOT (status='pending' AND expires_at<=clock_timestamp()) \
               OR $4='expired' AND status='pending' AND expires_at<=clock_timestamp()))",
        )
        .bind(org).bind(project).bind(before).bind(status).fetch_optional(&mut **tx).await?;
        if found.is_none() { return Err(CostError::InvalidInput); }
    }
    let sql = format!(
        "SELECT {APPROVAL_COLUMNS} FROM factory_cost_approvals a JOIN factory_cost_budgets b ON b.id=a.budget_id \
         WHERE a.org_id=$1 AND a.project_id=$2 AND b.org_id=$1 AND b.project_id=$2 \
           AND ($3::text IS NULL OR (a.status=$3 AND NOT (a.status='pending' AND a.expires_at<=clock_timestamp()) \
             OR $3='expired' AND a.status='pending' AND a.expires_at<=clock_timestamp())) \
           AND ($5::uuid IS NULL OR (a.created_at,a.id) < \
             (SELECT created_at,id FROM factory_cost_approvals WHERE org_id=$1 AND project_id=$2 AND id=$5)) \
         ORDER BY a.created_at DESC,a.id DESC LIMIT $4"
    );
    let at = Timestamp::now();
    let rows = sqlx::query_as::<_, ApprovalRow>(&sql)
        .bind(org).bind(project).bind(status).bind(limit.saturating_add(1)).bind(before)
        .fetch_all(&mut **tx).await?;
    let more = rows.len() > limit as usize;
    let mut approvals = rows.into_iter().map(|row| approval_dto(row, at)).collect::<Result<Vec<_>, _>>()?;
    approvals.truncate(limit as usize);
    let next = more.then(|| approvals.last().map(|row| row.approval_id)).flatten();
    Ok((approvals, next))
}

pub async fn request_increase(
    tx: &mut Transaction<'_, Postgres>,
    identity: &AttemptIdentity,
    context: DispatchCostContext<'_>,
    requested_limit: i64,
    reason: &str,
) -> Result<CostApproval, CostError> {
    identity.validate().map_err(|_| CostError::InvalidInput)?;
    let project = Uuid::parse_str(&identity.factory_project_id).map_err(|_| CostError::InvalidInput)?;
    let pending_start = Uuid::parse_str(&identity.pending_start_id).map_err(|_| CostError::InvalidInput)?;
    if project != context.project_id || requested_limit <= 0 || !valid_text(reason, 1024)
        || !valid_text(context.requested_by, 256) || !valid_text(context.owner_id, 256)
        || !valid_text(context.provider, 256) || !valid_text(context.model, 256)
        || context.grant_microusd <= 0 || !matches!(context.tier, "cheap" | "mid" | "smart")
    {
        return Err(CostError::InvalidInput);
    }
    let owner = lock_project(tx, &identity.org_id, project).await?;
    if owner != context.owner_id { return Err(CostError::NotOwner); }
    let goal_scoped: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM factory_cost_budgets \
        WHERE org_id=$1 AND project_id=$2 AND goal_id IS NOT NULL AND tier=$3)")
        .bind(&identity.org_id).bind(project).bind(context.tier).fetch_one(&mut **tx).await?;
    if goal_scoped { return Err(CostError::EnforcementUnavailable); }
    let budgets = sqlx::query_as::<_, (Uuid, String, String, i64)>(
        "SELECT id,unit,period,limit_amount FROM factory_cost_budgets \
         WHERE org_id=$1 AND project_id=$2 AND goal_id IS NULL AND tier=$3 ORDER BY id FOR UPDATE",
    )
    .bind(&identity.org_id).bind(project).bind(context.tier).fetch_all(&mut **tx).await?;
    for (budget, unit, period, current_limit) in budgets {
        let unit = match unit.as_str() {
            "microUsd" => Unit::Money,
            "calls" => Unit::Calls,
            _ => return Err(CostError::EnforcementUnavailable),
        };
        let (from, to) = period_bounds(&period, context.at)?;
        let current = usage(tx, MatchingBudget { id: budget, unit, period_from: from, period_to: to, limit: current_limit }).await?;
        let amount = if unit == Unit::Money { context.grant_microusd } else { 1 };
        let required = current.spent.saturating_add(current.reserved).saturating_add(amount);
        if required <= current_limit { continue; }
        let requested_limit = requested_limit.max(super::cost_control::approval_target(current_limit, required));
        if requested_limit <= current_limit || requested_limit < required { return Err(CostError::InvalidInput); }
        retire_stale_approvals(
            tx,
            &identity.org_id,
            project,
            Some(budget),
            pending_start,
            to_db(context.at)?,
        )
        .await?;
        let existing = sqlx::query_as::<_, ApprovalRow>(&format!(
            "SELECT {APPROVAL_COLUMNS} FROM factory_cost_approvals a \
             JOIN factory_cost_budgets b ON b.id=a.budget_id WHERE a.org_id=$1 AND a.project_id=$2 AND a.budget_id=$3 \
             AND a.pending_start_id=$4 AND a.status='pending' AND a.expires_at>$5 \
               AND b.org_id=$1 AND b.project_id=$2 \
             ORDER BY a.created_at DESC,a.id DESC LIMIT 1 FOR UPDATE OF a"
        ))
        .bind(&identity.org_id).bind(project).bind(budget).bind(pending_start).bind(to_db(context.at)?)
        .fetch_optional(&mut **tx).await?;
        if let Some(existing) = existing {
            if existing.provider == context.provider && existing.model == context.model
                && existing.grant_microusd >= context.grant_microusd && existing.requested_limit >= required
                && existing.current_limit == current_limit
            {
                return approval_dto(existing, context.at);
            }
            let updated = sqlx::query_as::<_, ApprovalRow>(&format!(
                "UPDATE factory_cost_approvals a SET current_limit=$4,provider=$5,model=$6,grant_microusd=$7,\
                 requested_limit=$8,spent=$9,created_at=$10,expires_at=$11,revision=a.revision+1 \
                 FROM factory_cost_budgets b WHERE a.org_id=$1 AND a.project_id=$2 AND a.id=$3 AND b.id=a.budget_id \
                 RETURNING {APPROVAL_COLUMNS}"
            ))
            .bind(&identity.org_id).bind(project).bind(existing.id).bind(current_limit)
            .bind(context.provider).bind(context.model).bind(context.grant_microusd)
            .bind(requested_limit.max(required).max(existing.requested_limit))
            .bind((current.unknown == 0).then_some(current.spent + current.reserved))
            .bind(to_db(context.at)?)
            .bind(to_db(context.at.checked_add(jiff::Span::new().minutes(15)).map_err(|_| CostError::InvalidInput)?)?)
            .fetch_one(&mut **tx).await?;
            bump_project(tx, &identity.org_id, project).await?;
            return approval_dto(updated, context.at);
        }
        let spent = (current.unknown == 0).then_some(current.spent + current.reserved);
        let expires_at = context.at.checked_add(jiff::Span::new().minutes(15)).map_err(|_| CostError::InvalidInput)?;
        let inserted: Uuid = sqlx::query_scalar("INSERT INTO factory_cost_approvals \
            (id,org_id,project_id,budget_id,owner_id,requested_by,current_limit,requested_limit,spent,blocked_work_item_ids,reason,pending_start_id,created_at,expires_at,provider,model,grant_microusd) \
            VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,$17) RETURNING id")
            .bind(Uuid::new_v4()).bind(&identity.org_id).bind(project).bind(budget).bind(&owner)
            .bind(context.requested_by).bind(current_limit).bind(requested_limit).bind(spent)
            .bind(serde_json::to_value([&identity.work_item_id]).map_err(json_error)?).bind(reason)
            .bind(pending_start).bind(to_db(context.at)?).bind(to_db(expires_at)?)
            .bind(context.provider).bind(context.model).bind(context.grant_microusd).fetch_one(&mut **tx).await?;
        bump_project(tx, &identity.org_id, project).await?;
        return approval_dto(lock_approval(tx, &identity.org_id, project, inserted).await?, context.at);
    }
    Err(CostError::LimitExceeded)
}

fn stored_budget(budget: CostBudget) -> StoredBudget {
    StoredBudget {
        id: budget.id,
        goal_id: budget.goal_id,
        tier: budget.tier,
        unit: budget.unit,
        period: budget.period,
        period_from: budget.period_from,
        period_to: budget.period_to,
        limit_amount: budget.limit_amount,
        spent: budget.spent,
        reserved: budget.reserved,
        remaining: budget.remaining,
        state: budget.state,
        revision: budget.revision,
        updated_at: budget.updated_at,
    }
}

fn public_budget(budget: StoredBudget) -> CostBudget {
    CostBudget {
        id: budget.id,
        goal_id: budget.goal_id,
        tier: budget.tier,
        unit: budget.unit,
        period: budget.period,
        period_from: budget.period_from,
        period_to: budget.period_to,
        limit_amount: budget.limit_amount,
        spent: budget.spent,
        reserved: budget.reserved,
        remaining: budget.remaining,
        state: budget.state,
        revision: budget.revision,
        updated_at: budget.updated_at,
    }
}

fn public_decision(stored: StoredDecision) -> CostApprovalDecision {
    CostApprovalDecision { approval: stored.approval, budget: stored.budget.map(public_budget) }
}

pub async fn approve_approval(
    tx: &mut Transaction<'_, Postgres>,
    org: &str,
    project: Uuid,
    id: Uuid,
    actor: &str,
    expected_revision: i64,
    idempotency_key: &str,
    request_hash: &str,
) -> Result<CostApprovalDecision, CostError> {
    validate_decision(org, actor, expected_revision, idempotency_key, request_hash)?;
    let owner = lock_project(tx, org, project).await?;
    if actor != owner { return Err(CostError::NotOwner); }
    if let Some(saved) = load_response::<StoredDecision>(tx, org, project, "cost_approval.approve", idempotency_key, request_hash).await? {
        return Ok(public_decision(saved));
    }
    let at = Timestamp::now();
    let at_db = to_db(at)?;
    let row = lock_approval(tx, org, project, id).await?;
    authorize(&row, &owner, actor, expected_revision, at_db)?;
    let budget = sqlx::query_as::<_, (i64, i64)>(
        "SELECT limit_amount,revision FROM factory_cost_budgets WHERE id=$1 AND org_id=$2 AND project_id=$3 FOR UPDATE",
    )
    .bind(row.budget_id).bind(org).bind(project).fetch_one(&mut **tx).await?;
    if budget.0 != row.current_limit { return Err(CostError::RevisionConflict); }
    let updated = sqlx::query_as::<_, ApprovalRow>(&format!(
        "UPDATE factory_cost_approvals a SET status='approved',revision=a.revision+1,decided_at=$4,decided_by=$5,expires_at=$4+interval '15 minutes' \
         FROM factory_cost_budgets b WHERE a.org_id=$1 AND a.project_id=$2 AND a.id=$3 AND b.id=a.budget_id \
         RETURNING {APPROVAL_COLUMNS}"
    ))
    .bind(org).bind(project).bind(id).bind(at_db).bind(actor).fetch_one(&mut **tx).await?;
    bump_project(tx, org, project).await?;
    let budget = get_budget(tx, org, project, row.budget_id, at).await?;
    let stored = StoredDecision { approval: approval_dto(updated, at)?, budget: Some(stored_budget(budget)) };
    store_response(tx, org, project, "cost_approval.approve", idempotency_key, request_hash, &stored).await?;
    Ok(public_decision(stored))
}

pub async fn requeue_approved_start(
    tx: &mut Transaction<'_, Postgres>,
    org: &str,
    project: Uuid,
    id: Uuid,
) -> Result<(), CostError> {
    let pending_start: Option<Uuid> = sqlx::query_scalar(
        "SELECT pending_start_id FROM factory_cost_approvals \
         WHERE org_id=$1 AND project_id=$2 AND id=$3 AND status='approved'",
    )
    .bind(org)
    .bind(project)
    .bind(id)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(CostError::NotFound)?;
    let pending_start = pending_start.ok_or(CostError::EnforcementUnavailable)?;
    let changed = sqlx::query(
        "UPDATE factory_pending_starts SET status='retry',attempts=0,available_at=clock_timestamp(), \
         lease_owner=NULL,lease_expires_at=NULL,last_error=NULL,failure_code=NULL,updated_at=clock_timestamp() \
         WHERE id=$1 AND org_id=$2 AND factory_project_id=$3 AND status='failed' \
           AND failure_code='cost_approval_required'",
    )
    .bind(pending_start)
    .bind(org)
    .bind(project.to_string())
    .execute(&mut **tx)
    .await?
    .rows_affected();
    if changed == 1 {
        return Ok(());
    }
    let retrying: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM factory_pending_starts \
         WHERE id=$1 AND org_id=$2 AND factory_project_id=$3 AND status='retry')",
    )
    .bind(pending_start)
    .bind(org)
    .bind(project.to_string())
    .fetch_one(&mut **tx)
    .await?;
    if retrying {
        Ok(())
    } else {
        Err(CostError::EnforcementUnavailable)
    }
}

pub async fn dismiss_approval(
    tx: &mut Transaction<'_, Postgres>,
    org: &str,
    project: Uuid,
    id: Uuid,
    actor: &str,
    expected_revision: i64,
    reason: &str,
    idempotency_key: &str,
    request_hash: &str,
) -> Result<CostApproval, CostError> {
    validate_decision(org, actor, expected_revision, idempotency_key, request_hash)?;
    if !valid_text(reason, 1024) { return Err(CostError::InvalidInput); }
    let owner = lock_project(tx, org, project).await?;
    if actor != owner { return Err(CostError::NotOwner); }
    if let Some(saved) = load_response::<CostApproval>(tx, org, project, "cost_approval.dismiss", idempotency_key, request_hash).await? {
        return Ok(saved);
    }
    let at = Timestamp::now();
    let row = lock_approval(tx, org, project, id).await?;
    authorize(&row, &owner, actor, expected_revision, to_db(at)?)?;
    let updated = sqlx::query_as::<_, ApprovalRow>(&format!(
        "UPDATE factory_cost_approvals a SET status='dismissed',revision=a.revision+1,decided_at=$4,decided_by=$5 \
         FROM factory_cost_budgets b WHERE a.org_id=$1 AND a.project_id=$2 AND a.id=$3 AND b.id=a.budget_id \
         RETURNING {APPROVAL_COLUMNS}"
    ))
    .bind(org).bind(project).bind(id).bind(to_db(at)?).bind(actor).fetch_one(&mut **tx).await?;
    bump_project(tx, org, project).await?;
    let approval = approval_dto(updated, at)?;
    store_response(tx, org, project, "cost_approval.dismiss", idempotency_key, request_hash, &approval).await?;
    Ok(approval)
}
