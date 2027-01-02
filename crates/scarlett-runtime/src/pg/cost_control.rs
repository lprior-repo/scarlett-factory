use jiff::Timestamp;
use serde::Serialize;
use sqlx::{Postgres, Transaction, types::chrono::{DateTime, Utc}};
use uuid::Uuid;

use super::work_item_funding::AttemptIdentity;

const MIGRATION: &str = include_str!("../../../../migrations/0440-cost-controls.sql");

#[derive(Debug, thiserror::Error)]
pub enum CostError {
    #[error(transparent)]
    Database(#[from] sqlx::Error),
    #[error("invalid cost control input")]
    InvalidInput,
    #[error("cost control row not found")]
    NotFound,
    #[error("revision conflict")]
    RevisionConflict,
    #[error("idempotency key was used for a different request")]
    IdempotencyConflict,
    #[error("only the owner can decide this request")]
    NotOwner,
    #[error("agents cannot approve their own increase")]
    SelfApproval,
    #[error("approval has expired")]
    Expired,
    #[error("request has already been decided")]
    AlreadyDecided,
    #[error("budget limit is exceeded")]
    LimitExceeded,
    #[error("budget scope cannot be enforced")]
    EnforcementUnavailable,
    #[error("model is not eligible")]
    IneligibleModel,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CostBudget {
    pub id: Uuid,
    pub goal_id: Option<String>,
    pub tier: String,
    pub unit: String,
    pub period: String,
    pub period_from: Timestamp,
    pub period_to: Timestamp,
    pub limit_amount: i64,
    pub spent: Option<i64>,
    pub reserved: i64,
    pub remaining: Option<i64>,
    pub revision: i64,
    pub updated_at: Timestamp,
}

#[derive(sqlx::FromRow)]
struct BudgetRow {
    id: Uuid,
    goal_id: Option<String>,
    tier: String,
    unit: String,
    period: String,
    limit_amount: i64,
    revision: i64,
    updated_at: DateTime<Utc>,
}

#[derive(Clone, Debug)]
pub struct BudgetInput {
    pub id: Uuid,
    pub owner_id: String,
    pub goal_id: Option<String>,
    pub tier: String,
    pub unit: String,
    pub period: String,
    pub limit_amount: i64,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BudgetSnapshot {
    pub goal_id: Option<String>,
    pub tier: String,
    pub unit: String,
    pub period: String,
    pub period_from: Timestamp,
    pub period_to: Timestamp,
    pub limit_amount: i64,
    pub spent: Option<i64>,
    pub reserved: i64,
    pub remaining: Option<i64>,
    pub state: String,
    pub unknown_calls: i64,
    pub updated_at: Timestamp,
}

#[derive(Clone, Copy, Debug)]
pub struct DispatchCostContext<'a> {
    pub project_id: Uuid,
    pub role: &'a str,
    pub tier: &'a str,
    pub requested_by: &'a str,
    pub owner_id: &'a str,
    pub approval_id: Uuid,
    pub at: Timestamp,
}

#[derive(Clone, Copy, Debug)]
struct Usage {
    spent: i64,
    reserved: i64,
    unknown: i64,
}

#[derive(Clone, Copy, Debug)]
struct MatchingBudget {
    id: Uuid,
    money: bool,
    period_from: Timestamp,
    period_to: Timestamp,
}

fn to_db(value: Timestamp) -> Result<DateTime<Utc>, CostError> {
    DateTime::from_timestamp(value.as_second(), value.subsec_nanosecond())
        .ok_or(CostError::InvalidInput)
}

fn from_db(value: DateTime<Utc>) -> Result<Timestamp, CostError> {
    Timestamp::new(value.timestamp(), value.timestamp_subsec_nanos())
        .map_err(|_| CostError::InvalidInput)
}

pub fn period_bounds(period: &str, at: Timestamp) -> Result<(Timestamp, Timestamp), CostError> {
    let zone = jiff::tz::TimeZone::UTC;
    let date = at.to_zoned(zone).date();
    let (start, end) = match period {
        "daily" => (date, date.tomorrow().map_err(|_| CostError::InvalidInput)?),
        "weekly" => {
            let start = date
                .checked_sub(jiff::Span::new().days(i64::from(date.weekday().to_monday_zero_offset())))
                .map_err(|_| CostError::InvalidInput)?;
            (
                start,
                start.checked_add(jiff::Span::new().weeks(1)).map_err(|_| CostError::InvalidInput)?,
            )
        }
        "monthly" => {
            let start = date.with().day(1).map_err(|_| CostError::InvalidInput)?;
            let end = if start.month() == 12 {
                start.with().year(start.year() + 1).month(1).map_err(|_| CostError::InvalidInput)?
            } else {
                start.with().month(start.month() + 1).map_err(|_| CostError::InvalidInput)?
            };
            (start, end)
        }
        _ => return Err(CostError::InvalidInput),
    };
    Ok((start.to_zoned(zone).timestamp(), end.to_zoned(zone).timestamp()))
}

pub async fn ensure_schema_in(tx: &mut Transaction<'_, Postgres>) -> Result<(), sqlx::Error> {
    sqlx::raw_sql(MIGRATION).execute(&mut **tx).await
}

async fn installed(tx: &mut Transaction<'_, Postgres>) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar("SELECT to_regclass('factory_cost_budgets') IS NOT NULL")
        .fetch_one(&mut **tx)
        .await
}

fn valid_text(value: &str, maximum: usize) -> bool {
    !value.trim().is_empty() && value.len() <= maximum && !value.chars().any(char::is_control)
}

fn validate_budget(input: &BudgetInput) -> Result<(), CostError> {
    if input.limit_amount <= 0
        || !valid_text(&input.owner_id, 256)
        || !matches!(input.tier.as_str(), "cheap" | "mid" | "smart")
        || !matches!(input.unit.as_str(), "microUsd" | "milliGpuHours" | "calls")
        || !matches!(input.period.as_str(), "daily" | "weekly" | "monthly")
        || input.goal_id.as_ref().is_some_and(|goal| !valid_text(goal, 256))
    {
        return Err(CostError::InvalidInput);
    }
    Ok(())
}

async fn lock_project(
    tx: &mut Transaction<'_, Postgres>,
    org_id: &str,
    project_id: Uuid,
) -> Result<i64, CostError> {
    sqlx::query(
        "INSERT INTO factory_cost_project_state (org_id,project_id) VALUES ($1,$2) ON CONFLICT DO NOTHING",
    )
    .bind(org_id)
    .bind(project_id)
    .execute(&mut **tx)
    .await?;
    sqlx::query_scalar(
        "SELECT revision FROM factory_cost_project_state WHERE org_id=$1 AND project_id=$2 FOR UPDATE",
    )
    .bind(org_id)
    .bind(project_id)
    .fetch_one(&mut **tx)
    .await
    .map_err(Into::into)
}

async fn bump_project(
    tx: &mut Transaction<'_, Postgres>,
    org_id: &str,
    project_id: Uuid,
) -> Result<(), CostError> {
    sqlx::query(
        "UPDATE factory_cost_project_state SET revision=revision+1 WHERE org_id=$1 AND project_id=$2",
    )
    .bind(org_id)
    .bind(project_id)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

pub async fn project_revision(
    tx: &mut Transaction<'_, Postgres>,
    org_id: &str,
    project_id: Uuid,
) -> Result<i64, CostError> {
    Ok(sqlx::query_scalar(
        "SELECT COALESCE((SELECT revision FROM factory_cost_project_state WHERE org_id=$1 AND project_id=$2),1)",
    )
    .bind(org_id)
    .bind(project_id)
    .fetch_one(&mut **tx)
    .await?)
}

async fn usage(
    tx: &mut Transaction<'_, Postgres>,
    budget_id: Uuid,
    from: Timestamp,
    to: Timestamp,
    money: bool,
) -> Result<Usage, CostError> {
    let grant_reserved: i64 = if money {
        sqlx::query_scalar(
            "SELECT COALESCE(sum(remaining),0)::bigint FROM factory_cost_attempt_grants \
             WHERE budget_id=$1 AND period_from=$2 AND period_to=$3",
        )
        .bind(budget_id)
        .bind(to_db(from)?)
        .bind(to_db(to)?)
        .fetch_one(&mut **tx)
        .await?
    } else {
        0
    };
    let row = sqlx::query_as::<_, (i64, i64, i64)>(
        "SELECT \
         COALESCE(sum(actual_microusd) FILTER (WHERE status='settled' AND unit='microUsd'),0)::bigint + \
         count(*) FILTER (WHERE status='settled' AND unit='calls')::bigint, \
         COALESCE(sum(remaining) FILTER (WHERE status IN ('held','unknown')),0)::bigint, \
         count(*) FILTER (WHERE status='unknown')::bigint \
         FROM factory_cost_call_reservations \
         WHERE budget_id=$1 AND period_from=$2 AND period_to=$3",
    )
    .bind(budget_id)
    .bind(to_db(from)?)
    .bind(to_db(to)?)
    .fetch_one(&mut **tx)
    .await?;
    Ok(Usage {
        spent: row.0,
        reserved: grant_reserved + row.1,
        unknown: row.2,
    })
}

fn budget_dto(
    row: BudgetRow,
    usage: Usage,
    at: Timestamp,
) -> Result<CostBudget, CostError> {
    let (period_from, period_to) = period_bounds(&row.period, at)?;
    let complete = usage.unknown == 0;
    let used = usage.spent + usage.reserved;
    Ok(CostBudget {
        id: row.id,
        goal_id: row.goal_id,
        tier: row.tier,
        unit: row.unit,
        period: row.period,
        period_from,
        period_to,
        limit_amount: row.limit_amount,
        spent: complete.then_some(usage.spent),
        reserved: usage.reserved,
        remaining: complete.then_some((row.limit_amount - used).max(0)),
        revision: row.revision,
        updated_at: from_db(row.updated_at)?,
    })
}

pub async fn create_budget(
    tx: &mut Transaction<'_, Postgres>,
    org_id: &str,
    project_id: Uuid,
    input: &BudgetInput,
    at: Timestamp,
) -> Result<CostBudget, CostError> {
    validate_budget(input)?;
    lock_project(tx, org_id, project_id).await?;
    let row = sqlx::query_as::<_, BudgetRow>(
        "INSERT INTO factory_cost_budgets (id,org_id,project_id,owner_id,goal_id,tier,unit,period,limit_amount) \
         VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9) \
         RETURNING id,goal_id,tier,unit,period,limit_amount,revision,updated_at",
    )
    .bind(input.id)
    .bind(org_id)
    .bind(project_id)
    .bind(&input.owner_id)
    .bind(&input.goal_id)
    .bind(&input.tier)
    .bind(&input.unit)
    .bind(&input.period)
    .bind(input.limit_amount)
    .fetch_one(&mut **tx)
    .await?;
    bump_project(tx, org_id, project_id).await?;
    budget_dto(row, Usage { spent: 0, reserved: 0, unknown: 0 }, at)
}

pub async fn list_budgets(
    tx: &mut Transaction<'_, Postgres>,
    org_id: &str,
    project_id: Uuid,
    at: Timestamp,
) -> Result<Vec<CostBudget>, CostError> {
    let rows = sqlx::query_as::<_, BudgetRow>(
        "SELECT id,goal_id,tier,unit,period,limit_amount,revision,updated_at FROM factory_cost_budgets \
         WHERE org_id=$1 AND project_id=$2 ORDER BY created_at,id",
    )
    .bind(org_id)
    .bind(project_id)
    .fetch_all(&mut **tx)
    .await?;
    let mut result = Vec::with_capacity(rows.len());
    for row in rows {
        let (from, to) = period_bounds(&row.period, at)?;
        let current = usage(tx, row.id, from, to, row.unit == "microUsd").await?;
        result.push(budget_dto(row, current, at)?);
    }
    Ok(result)
}

pub async fn read_project_budgets(
    tx: &mut Transaction<'_, Postgres>,
    org_id: &str,
    project_id: Uuid,
    at: Timestamp,
) -> Result<Vec<BudgetSnapshot>, CostError> {
    Ok(list_budgets(tx, org_id, project_id, at)
        .await?
        .into_iter()
        .map(|budget| BudgetSnapshot {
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
            state: if budget.remaining == Some(0) {
                "exhausted".to_owned()
            } else if budget
                .remaining
                .is_some_and(|remaining| remaining * 5 <= budget.limit_amount)
            {
                "near_limit".to_owned()
            } else {
                "active".to_owned()
            },
            unknown_calls: 0,
            updated_at: budget.updated_at,
        })
        .collect())
}

pub async fn get_budget(
    tx: &mut Transaction<'_, Postgres>,
    org_id: &str,
    project_id: Uuid,
    id: Uuid,
    at: Timestamp,
) -> Result<CostBudget, CostError> {
    let row = sqlx::query_as::<_, BudgetRow>(
        "SELECT id,goal_id,tier,unit,period,limit_amount,revision,updated_at FROM factory_cost_budgets \
         WHERE id=$1 AND org_id=$2 AND project_id=$3",
    )
    .bind(id)
    .bind(org_id)
    .bind(project_id)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(CostError::NotFound)?;
    let (from, to) = period_bounds(&row.period, at)?;
    let current = usage(tx, id, from, to, row.unit == "microUsd").await?;
    budget_dto(row, current, at)
}

pub async fn update_budget(
    tx: &mut Transaction<'_, Postgres>,
    org_id: &str,
    project_id: Uuid,
    id: Uuid,
    actor: &str,
    expected_revision: i64,
    limit_amount: i64,
    at: Timestamp,
) -> Result<CostBudget, CostError> {
    if limit_amount <= 0 {
        return Err(CostError::InvalidInput);
    }
    if lock_project(tx, org_id, project_id).await? != expected_revision {
        return Err(CostError::RevisionConflict);
    }
    let existing = sqlx::query_as::<_, (String, String)>(
        "SELECT owner_id,unit FROM factory_cost_budgets WHERE id=$1 AND org_id=$2 AND project_id=$3 FOR UPDATE",
    )
    .bind(id)
    .bind(org_id)
    .bind(project_id)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(CostError::NotFound)?;
    if existing.0 != actor {
        return Err(CostError::NotOwner);
    }
    let row = sqlx::query_as::<_, BudgetRow>(
        "UPDATE factory_cost_budgets SET limit_amount=$4,revision=revision+1,updated_at=clock_timestamp() \
         WHERE id=$1 AND org_id=$2 AND project_id=$3 \
         RETURNING id,goal_id,tier,unit,period,limit_amount,revision,updated_at",
    )
    .bind(id)
    .bind(org_id)
    .bind(project_id)
    .bind(limit_amount)
    .fetch_one(&mut **tx)
    .await?;
    let (from, to) = period_bounds(&row.period, at)?;
    let current = usage(tx, id, from, to, existing.1 == "microUsd").await?;
    if current.spent + current.reserved > limit_amount {
        return Err(CostError::InvalidInput);
    }
    bump_project(tx, org_id, project_id).await?;
    budget_dto(row, current, at)
}

async fn matching_budgets(
    tx: &mut Transaction<'_, Postgres>,
    identity: &AttemptIdentity,
    context: DispatchCostContext<'_>,
) -> Result<Vec<MatchingBudget>, CostError> {
    let rows = sqlx::query_as::<_, (Uuid, String, String)>(
        "SELECT id,unit,period FROM factory_cost_budgets \
         WHERE org_id=$1 AND project_id=$2 AND goal_id IS NULL AND tier=$3 ORDER BY id FOR UPDATE",
    )
    .bind(&identity.org_id)
    .bind(context.project_id)
    .bind(context.tier)
    .fetch_all(&mut **tx)
    .await?;
    let goal_scoped: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM factory_cost_budgets \
         WHERE org_id=$1 AND project_id=$2 AND goal_id IS NOT NULL AND tier=$3)",
    )
    .bind(&identity.org_id)
    .bind(context.project_id)
    .bind(context.tier)
    .fetch_one(&mut **tx)
    .await?;
    if goal_scoped {
        return Err(CostError::EnforcementUnavailable);
    }
    let mut result = Vec::with_capacity(rows.len());
    for (id, unit, period) in rows {
        let money = match unit.as_str() {
            "microUsd" => true,
            "calls" => false,
            _ => return Err(CostError::EnforcementUnavailable),
        };
        let (period_from, period_to) = period_bounds(&period, context.at)?;
        result.push(MatchingBudget { id, money, period_from, period_to });
    }
    Ok(result)
}

pub async fn authorize_dispatch_in(
    tx: &mut Transaction<'_, Postgres>,
    identity: &AttemptIdentity,
    context: DispatchCostContext<'_>,
) -> Result<(), CostError> {
    if !installed(tx).await? {
        return Ok(());
    }
    let project_id = Uuid::parse_str(&identity.factory_project_id).map_err(|_| CostError::InvalidInput)?;
    if project_id != context.project_id {
        return Err(CostError::InvalidInput);
    }
    let existing: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM factory_cost_dispatch_context \
         WHERE pending_start_id=$1::uuid AND work_item_generation=$2 AND attempt_ordinal=$3)",
    )
    .bind(&identity.pending_start_id)
    .bind(identity.work_item_generation)
    .bind(identity.attempt_ordinal)
    .fetch_one(&mut **tx)
    .await?;
    if existing {
        return Ok(());
    }
    let budgets = matching_budgets(tx, identity, context).await?;
    if budgets.is_empty() {
        return Ok(());
    }
    let grant: i64 = sqlx::query_scalar(
        "SELECT granted_microusd FROM factory_work_item_funding_reservations \
         WHERE pending_start_id=$1::uuid AND work_item_generation=$2 AND attempt_ordinal=$3",
    )
    .bind(&identity.pending_start_id)
    .bind(identity.work_item_generation)
    .bind(identity.attempt_ordinal)
    .fetch_one(&mut **tx)
    .await?;
    for budget in &budgets {
        let current = usage(tx, budget.id, budget.period_from, budget.period_to, budget.money).await?;
        let amount = if budget.money { grant } else { 0 };
        let limit: i64 = sqlx::query_scalar("SELECT limit_amount FROM factory_cost_budgets WHERE id=$1")
            .bind(budget.id)
            .fetch_one(&mut **tx)
            .await?;
        if current.spent + current.reserved + amount > limit {
            return Err(CostError::LimitExceeded);
        }
    }
    sqlx::query(
        "INSERT INTO factory_cost_dispatch_context \
         (pending_start_id,work_item_generation,attempt_ordinal,org_id,project_id,work_item_id,role,tier,requested_by,owner_id,approval_id,admitted_at) \
         VALUES ($1::uuid,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12)",
    )
    .bind(&identity.pending_start_id)
    .bind(identity.work_item_generation)
    .bind(identity.attempt_ordinal)
    .bind(&identity.org_id)
    .bind(project_id)
    .bind(&identity.work_item_id)
    .bind(context.role)
    .bind(context.tier)
    .bind(context.requested_by)
    .bind(context.owner_id)
    .bind(context.approval_id)
    .bind(to_db(context.at)?)
    .execute(&mut **tx)
    .await?;
    for budget in &budgets {
        if budget.money {
            sqlx::query(
                "INSERT INTO factory_cost_attempt_grants \
                 (budget_id,pending_start_id,work_item_generation,attempt_ordinal,period_from,period_to,amount,remaining) \
                 VALUES ($1,$2::uuid,$3,$4,$5,$6,$7,$7)",
            )
            .bind(budget.id)
            .bind(&identity.pending_start_id)
            .bind(identity.work_item_generation)
            .bind(identity.attempt_ordinal)
            .bind(to_db(budget.period_from)?)
            .bind(to_db(budget.period_to)?)
            .bind(grant)
            .execute(&mut **tx)
            .await?;
        }
    }
    Ok(())
}

pub async fn record_refusal(
    pool: &sqlx::PgPool,
    identity: &AttemptIdentity,
    context: DispatchCostContext<'_>,
) -> Result<Uuid, CostError> {
    let mut tx = pool.begin().await?;
    let budget = sqlx::query_as::<_, (Uuid, i64, String, String)>(
        "SELECT id,limit_amount,unit,period FROM factory_cost_budgets \
         WHERE org_id=$1 AND project_id=$2 AND goal_id IS NULL AND tier=$3 ORDER BY id FOR UPDATE",
    )
    .bind(&identity.org_id)
    .bind(context.project_id)
    .bind(context.tier)
    .fetch_all(&mut tx)
    .await?
    .into_iter()
    .find(|row| row.2 == "microUsd" || row.2 == "calls")
    .ok_or(CostError::NotFound)?;
    let (from, to) = period_bounds(&budget.3, context.at)?;
    let current = usage(&mut tx, budget.0, from, to, budget.2 == "microUsd").await?;
    let grant: i64 = sqlx::query_scalar(
        "SELECT COALESCE((SELECT granted_microusd FROM factory_work_item_funding_reservations \
         WHERE pending_start_id=$1::uuid AND work_item_generation=$2 AND attempt_ordinal=$3),1)",
    )
    .bind(&identity.pending_start_id)
    .bind(identity.work_item_generation)
    .bind(identity.attempt_ordinal)
    .fetch_one(&mut tx)
    .await?;
    let amount = if budget.2 == "microUsd" { grant } else { 1 };
    let requested_limit = (current.spent + current.reserved + amount).max(budget.1 + amount);
    sqlx::query(
        "INSERT INTO factory_cost_approvals \
         (id,org_id,project_id,budget_id,pending_start_id,work_item_id,requested_by,owner_id,requested_limit,reason,expires_at) \
         VALUES ($1,$2,$3,$4,$5::uuid,$6,$7,$8,$9,$10,$11) ON CONFLICT DO NOTHING",
    )
    .bind(context.approval_id)
    .bind(&identity.org_id)
    .bind(context.project_id)
    .bind(budget.0)
    .bind(&identity.pending_start_id)
    .bind(&identity.work_item_id)
    .bind(context.requested_by)
    .bind(context.owner_id)
    .bind(requested_limit)
    .bind("Cost budget exhausted before provider call")
    .bind(to_db(Timestamp::from_second(context.at.as_second() + 604_800).map_err(|_| CostError::InvalidInput)?)?)
    .execute(&mut tx)
    .await?;
    tx.commit().await?;
    Ok(context.approval_id)
}

async fn dispatch_context(
    tx: &mut Transaction<'_, Postgres>,
    identity: &AttemptIdentity,
) -> Result<Option<(Uuid, String, Timestamp)>, CostError> {
    sqlx::query_as(
        "SELECT project_id,tier,admitted_at FROM factory_cost_dispatch_context \
         WHERE pending_start_id=$1::uuid AND work_item_generation=$2 AND attempt_ordinal=$3 \
           AND org_id=$4",
    )
    .bind(&identity.pending_start_id)
    .bind(identity.work_item_generation)
    .bind(identity.attempt_ordinal)
    .bind(&identity.org_id)
    .fetch_optional(&mut **tx)
    .await
    .map_err(Into::into)
}

pub async fn reserve_provider_call_in(
    tx: &mut Transaction<'_, Postgres>,
    identity: &AttemptIdentity,
    call_number: i64,
    max_microusd: i64,
) -> Result<(), CostError> {
    if !installed(tx).await? {
        return Ok(());
    }
    let Some((project_id, tier, admitted_at)) = dispatch_context(tx, identity).await? else {
        return Ok(());
    };
    let budgets = sqlx::query_as::<_, (Uuid, String, String)>(
        "SELECT id,unit,period FROM factory_cost_budgets \
         WHERE org_id=$1 AND project_id=$2 AND goal_id IS NULL AND tier=$3 ORDER BY id FOR UPDATE",
    )
    .bind(&identity.org_id)
    .bind(project_id)
    .bind(tier)
    .fetch_all(&mut **tx)
    .await?;
    for (budget_id, unit, period) in budgets {
        let (from, to) = period_bounds(&period, admitted_at)?;
        let money = match unit.as_str() {
            "microUsd" => true,
            "calls" => false,
            _ => return Err(CostError::EnforcementUnavailable),
        };
        let current = usage(tx, budget_id, from, to, money).await?;
        let amount = if money { max_microusd } else { 1 };
        let limit: i64 = sqlx::query_scalar("SELECT limit_amount FROM factory_cost_budgets WHERE id=$1")
            .bind(budget_id)
            .fetch_one(&mut **tx)
            .await?;
        if current.spent + current.reserved + amount > limit {
            return Err(CostError::LimitExceeded);
        }
        if money {
            let changed = sqlx::query(
                "UPDATE factory_cost_attempt_grants SET remaining=remaining-$5 \
                 WHERE budget_id=$1 AND pending_start_id=$2::uuid AND work_item_generation=$3 \
                   AND attempt_ordinal=$4 AND period_from=$6 AND period_to=$7 AND remaining>=$5",
            )
            .bind(budget_id)
            .bind(&identity.pending_start_id)
            .bind(identity.work_item_generation)
            .bind(identity.attempt_ordinal)
            .bind(max_microusd)
            .bind(to_db(from)?)
            .bind(to_db(to)?)
            .execute(&mut **tx)
            .await?
            .rows_affected();
            if changed != 1 {
                return Err(CostError::LimitExceeded);
            }
        }
        let _ = call_number;
    }
    Ok(())
}

pub async fn attach_provider_call_in(
    tx: &mut Transaction<'_, Postgres>,
    ticket_id: &str,
    identity: &AttemptIdentity,
    call_number: i64,
    max_microusd: i64,
) -> Result<(), CostError> {
    if !installed(tx).await? {
        return Ok(());
    }
    let Some((project_id, tier, admitted_at)) = dispatch_context(tx, identity).await? else {
        return Ok(());
    };
    let budgets = sqlx::query_as::<_, (Uuid, String, String)>(
        "SELECT id,unit,period FROM factory_cost_budgets \
         WHERE org_id=$1 AND project_id=$2 AND goal_id IS NULL AND tier=$3 ORDER BY id",
    )
    .bind(&identity.org_id)
    .bind(project_id)
    .bind(tier)
    .fetch_all(&mut **tx)
    .await?;
    for (budget_id, unit, period) in budgets {
        if unit == "milliGpuHours" {
            return Err(CostError::EnforcementUnavailable);
        }
        let (from, to) = period_bounds(&period, admitted_at)?;
        let amount = if unit == "microUsd" { max_microusd } else { 1 };
        sqlx::query(
            "INSERT INTO factory_cost_call_reservations \
             (budget_id,ticket_id,org_id,project_id,pending_start_id,work_item_generation,attempt_ordinal,call_number,work_item_id,unit,period_from,period_to,amount,remaining) \
             VALUES ($1,$2::uuid,$3,$4,$5::uuid,$6,$7,$8,$9,$10,$11,$12,$13,$13)",
        )
        .bind(budget_id)
        .bind(ticket_id)
        .bind(&identity.org_id)
        .bind(project_id)
        .bind(&identity.pending_start_id)
        .bind(identity.work_item_generation)
        .bind(identity.attempt_ordinal)
        .bind(call_number)
        .bind(&identity.work_item_id)
        .bind(unit)
        .bind(to_db(from)?)
        .bind(to_db(to)?)
        .bind(amount)
        .execute(&mut **tx)
        .await?;
    }
    Ok(())
}

pub async fn settle_provider_call_in(
    tx: &mut Transaction<'_, Postgres>,
    ticket_id: &str,
    actual_microusd: i64,
    attempt_active: bool,
) -> Result<(), CostError> {
    if !installed(tx).await? {
        return Ok(());
    }
    let rows = sqlx::query_as::<_, (Uuid, String, i64)>(
        "SELECT budget_id,unit,remaining FROM factory_cost_call_reservations \
         WHERE ticket_id=$1::uuid AND status IN ('held','unknown') FOR UPDATE",
    )
    .bind(ticket_id)
    .fetch_all(&mut **tx)
    .await?;
    for (budget_id, unit, remaining) in rows {
        let new_remaining = if unit == "microUsd" && attempt_active {
            remaining.saturating_sub(actual_microusd)
        } else {
            0
        };
        sqlx::query(
            "UPDATE factory_cost_call_reservations SET status='settled',actual_microusd=$3,remaining=$4,updated_at=clock_timestamp() \
             WHERE budget_id=$1 AND ticket_id=$2::uuid AND status IN ('held','unknown')",
        )
        .bind(budget_id)
        .bind(ticket_id)
        .bind(if unit == "microUsd" { actual_microusd } else { 0 })
        .bind(new_remaining)
        .execute(&mut **tx)
        .await?;
    }
    Ok(())
}

pub async fn release_attempt_grant_in(
    tx: &mut Transaction<'_, Postgres>,
    pending_start_id: &str,
    generation: i64,
    ordinal: i64,
    remaining_microusd: i64,
) -> Result<(), sqlx::Error> {
    if !installed(tx).await? {
        return Ok(());
    }
    let rows = sqlx::query_as::<_, (Uuid, i64)>(
        "SELECT budget_id,remaining FROM factory_cost_attempt_grants \
         WHERE pending_start_id=$1::uuid AND work_item_generation=$2 AND attempt_ordinal=$3 FOR UPDATE",
    )
    .bind(pending_start_id)
    .bind(generation)
    .bind(ordinal)
    .fetch_all(&mut **tx)
    .await?;
    for (budget_id, remaining) in rows {
        let release = remaining.min(remaining_microusd);
        sqlx::query(
            "UPDATE factory_cost_attempt_grants SET remaining=remaining-$3 \
             WHERE budget_id=$1 AND pending_start_id=$2::uuid AND work_item_generation=$4 AND attempt_ordinal=$5",
        )
        .bind(budget_id)
        .bind(pending_start_id)
        .bind(release)
        .bind(generation)
        .bind(ordinal)
        .execute(&mut **tx)
        .await?;
    }
    Ok(())
}
