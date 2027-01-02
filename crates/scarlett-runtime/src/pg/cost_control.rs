use jiff::Timestamp;
use serde::Serialize;
use sqlx::{Postgres, Transaction, types::chrono::{DateTime, Utc}};
use uuid::Uuid;

use super::work_item_funding::AttemptIdentity;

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
    pub state: String,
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
    pub provider: &'a str,
    pub model: &'a str,
    pub grant_microusd: i64,
    pub at: Timestamp,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Usage {
    pub(super) spent: i64,
    pub(super) reserved: i64,
    pub(super) unknown: i64,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct MatchingBudget {
    pub(super) id: Uuid,
    pub(super) unit: Unit,
    pub(super) period_from: Timestamp,
    pub(super) period_to: Timestamp,
    pub(super) limit: i64,
}

#[derive(Clone, Copy)]
pub(super) struct ConsumedApproval {
    pub(super) budget_id: Uuid,
    pub(super) current_limit: i64,
    pub(super) requested_limit: i64,
}

pub(super) async fn consume_approval(
    tx: &mut Transaction<'_, Postgres>,
    identity: &AttemptIdentity,
    context: DispatchCostContext<'_>,
) -> Result<Option<ConsumedApproval>, CostError> {
    if context.approval_id.is_nil() {
        return Ok(None);
    }
    let pending_start = Uuid::parse_str(&identity.pending_start_id).map_err(|_| CostError::InvalidInput)?;
    let row = sqlx::query_as::<_, (
        Uuid,
        i64,
        i64,
        Option<DateTime<Utc>>,
        DateTime<Utc>,
        String,
        String,
        i64,
        serde_json::Value,
    )>(
        "SELECT budget_id,current_limit,requested_limit,consumed_at,expires_at,provider,model,grant_microusd,blocked_work_item_ids \
         FROM factory_cost_approvals WHERE id=$1 AND org_id=$2 AND project_id=$3 \
           AND pending_start_id=$4 AND status='approved' AND decided_by IS NOT NULL \
         FOR UPDATE",
    )
    .bind(context.approval_id)
    .bind(&identity.org_id)
    .bind(context.project_id)
    .bind(pending_start)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(CostError::NotFound)?;
    if row.3.is_some() {
        return Err(CostError::AlreadyDecided);
    }
    if row.4 <= to_db(context.at)? {
        return Err(CostError::Expired);
    }
    if row.5 != context.provider
        || row.6 != context.model
        || context.grant_microusd <= 0
        || context.grant_microusd > row.7
    {
        return Err(CostError::AlreadyDecided);
    }
    let work_items: Vec<String> = serde_json::from_value(row.8)
        .map_err(|error| CostError::Database(sqlx::Error::Decode(Box::new(error))))?;
    if !work_items.iter().any(|item| item == &identity.work_item_id) {
        return Err(CostError::NotFound);
    }
    let budget = sqlx::query_as::<_, (String, String, String, i64)>(
        "SELECT org_id,project_id::text,tier,limit_amount FROM factory_cost_budgets WHERE id=$1 FOR UPDATE",
    )
    .bind(row.0)
    .fetch_one(&mut **tx)
    .await?;
    if budget.0 != identity.org_id
        || budget.1 != context.project_id.to_string()
        || budget.2 != context.tier
    {
        return Err(CostError::NotFound);
    }
    if budget.3 != row.1 {
        return Err(CostError::RevisionConflict);
    }
    let inserted = sqlx::query(
        "INSERT INTO factory_cost_approval_consumptions \
         (approval_id,pending_start_id,budget_id,work_item_generation,attempt_ordinal,consumed_at) \
         VALUES ($1,$2,$3,$4,$5,$6) ON CONFLICT DO NOTHING",
    )
    .bind(context.approval_id)
    .bind(pending_start)
    .bind(row.0)
    .bind(identity.work_item_generation)
    .bind(identity.attempt_ordinal)
    .bind(to_db(context.at)?)
    .execute(&mut **tx)
    .await?
    .rows_affected();
    if inserted != 1 {
        return Err(CostError::AlreadyDecided);
    }
    let changed = sqlx::query(
        "UPDATE factory_cost_approvals SET consumed_at=$4,revision=revision+1 \
         WHERE id=$1 AND org_id=$2 AND project_id=$3 AND consumed_at IS NULL",
    )
    .bind(context.approval_id)
    .bind(&identity.org_id)
    .bind(context.project_id)
    .bind(to_db(context.at)?)
    .execute(&mut **tx)
    .await?
    .rows_affected();
    if changed != 1 {
        return Err(CostError::AlreadyDecided);
    }
    Ok(Some(ConsumedApproval {
        budget_id: row.0,
        current_limit: row.1,
        requested_limit: row.2,
    }))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Unit {
    Money,
    Calls,
}

pub(super) fn to_db(value: Timestamp) -> Result<DateTime<Utc>, CostError> {
    let nanos = u32::try_from(value.subsec_nanosecond()).map_err(|_| CostError::InvalidInput)?;
    DateTime::from_timestamp(value.as_second(), nanos).ok_or(CostError::InvalidInput)
}

pub(super) fn from_db(value: DateTime<Utc>) -> Result<Timestamp, CostError> {
    let nanos = i32::try_from(value.timestamp_subsec_nanos()).map_err(|_| CostError::InvalidInput)?;
    Timestamp::new(value.timestamp(), nanos).map_err(|_| CostError::InvalidInput)
}

pub fn period_bounds(period: &str, at: Timestamp) -> Result<(Timestamp, Timestamp), CostError> {
    let zone = jiff::tz::TimeZone::UTC;
    let date = at.to_zoned_datetime(zone.clone()).date();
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
            let start = date.with().day(1).build().map_err(|_| CostError::InvalidInput)?;
            let end = if start.month() == 12 {
                start.with().year(start.year() + 1).month(1).build().map_err(|_| CostError::InvalidInput)?
            } else {
                start.with().month(start.month() + 1).build().map_err(|_| CostError::InvalidInput)?
            };
            (start, end)
        }
        _ => return Err(CostError::InvalidInput),
    };
    Ok((
        start.to_zoned_datetime(zone.clone()).map_err(|_| CostError::InvalidInput)?.timestamp(),
        end.to_zoned_datetime(zone).map_err(|_| CostError::InvalidInput)?.timestamp(),
    ))
}

pub(super) fn valid_text(value: &str, maximum: usize) -> bool {
    !value.trim().is_empty() && value.len() <= maximum && !value.chars().any(char::is_control)
}

pub(super) fn approval_target(current_limit: i64, required: i64) -> i64 {
    let increase = required.saturating_sub(current_limit).max(1);
    let headroom = increase.saturating_add(4) / 5;
    required.saturating_add(headroom.max(1))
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

pub(super) async fn installed(tx: &mut Transaction<'_, Postgres>) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar("SELECT to_regclass('factory_cost_budgets') IS NOT NULL")
        .fetch_one(&mut **tx)
        .await
}

async fn lock_project(
    tx: &mut Transaction<'_, Postgres>,
    org_id: &str,
    project_id: Uuid,
) -> Result<i64, CostError> {
    let owner: Option<String> = sqlx::query_scalar(
        "SELECT created_by FROM projects WHERE id=$1 AND org_id=$2",
    )
    .bind(project_id)
    .bind(org_id)
    .fetch_optional(&mut **tx)
    .await?;
    if owner.is_none() {
        return Err(CostError::NotFound);
    }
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

pub(super) async fn agent_call_usage(
    tx: &mut Transaction<'_, Postgres>,
    budget: MatchingBudget,
) -> Result<Usage, CostError> {
    let recorded: bool = sqlx::query_scalar("SELECT to_regclass('factory_agent_calls') IS NOT NULL")
        .fetch_one(&mut **tx)
        .await?;
    if !recorded {
        return Ok(Usage { spent: 0, reserved: 0, unknown: 0 });
    }
    let row = sqlx::query_as::<_, (i64, i64, i64)>(
        "SELECT COALESCE(sum(actual) FILTER (WHERE state='settled' AND $4),0)::bigint + \
                count(*) FILTER (WHERE state='settled' AND NOT $4)::bigint AS spent, \
                COALESCE(sum(cap) FILTER (WHERE state IN ('reserved','expired')),0)::bigint AS reserved, \
                count(*) FILTER (WHERE state='expired')::bigint AS unknown \
         FROM factory_agent_calls WHERE budget_id=$1 AND requested_at>=$2 AND requested_at<$3",
    )
    .bind(budget.id)
    .bind(to_db(budget.period_from)?)
    .bind(to_db(budget.period_to)?)
    .bind(budget.unit == Unit::Money)
    .fetch_one(&mut **tx)
    .await?;
    Ok(Usage { spent: row.0, reserved: row.1, unknown: row.2 })
}

pub(super) async fn usage(
    tx: &mut Transaction<'_, Postgres>,
    budget: MatchingBudget,
) -> Result<Usage, CostError> {
    let row = sqlx::query_as::<_, (i64, i64, i64)>(
        "WITH call_usage AS ( \
           SELECT COALESCE(sum(actual) FILTER (WHERE state='settled' AND $4),0)::bigint + \
                  count(*) FILTER (WHERE state='settled' AND NOT $4)::bigint AS spent, \
                  COALESCE(sum(cap) FILTER (WHERE state IN ('reserved','expired')),0)::bigint AS reserved, \
                  count(*) FILTER (WHERE state='expired')::bigint AS unknown \
           FROM factory_cost_calls WHERE budget_id=$1 AND requested_at>=$2 AND requested_at<$3 \
         ), grant_usage AS ( \
           SELECT COALESCE(sum(remaining),0)::bigint AS reserved FROM factory_cost_attempt_grants \
           WHERE budget_id=$1 AND period_from=$2 AND period_to=$3 AND $4 \
         ) \
         SELECT call_usage.spent, call_usage.reserved + grant_usage.reserved, call_usage.unknown \
         FROM call_usage CROSS JOIN grant_usage",
    )
    .bind(budget.id)
    .bind(to_db(budget.period_from)?)
    .bind(to_db(budget.period_to)?)
    .bind(budget.unit == Unit::Money)
    .fetch_one(&mut **tx)
    .await?;
    let agent = agent_call_usage(tx, budget).await?;
    Ok(Usage {
        spent: row.0.saturating_add(agent.spent),
        reserved: row.1.saturating_add(agent.reserved),
        unknown: row.2.saturating_add(agent.unknown),
    })
}

fn budget_dto(row: BudgetRow, usage: Usage, at: Timestamp) -> Result<CostBudget, CostError> {
    let (period_from, period_to) = period_bounds(&row.period, at)?;
    budget_window_dto(row, usage, period_from, period_to)
}

fn budget_window_dto(
    row: BudgetRow,
    usage: Usage,
    period_from: Timestamp,
    period_to: Timestamp,
) -> Result<CostBudget, CostError> {
    let complete = usage.unknown == 0;
    let used = usage.spent.saturating_add(usage.reserved);
    let remaining = complete.then_some(row.limit_amount.saturating_sub(used));
    let state = if !complete {
        "unknown"
    } else if remaining.is_some_and(|value| value < 0) {
        "over_limit"
    } else if remaining == Some(0) {
        "exhausted"
    } else if remaining.is_some_and(|value| value.saturating_mul(5) <= row.limit_amount) {
        "near_limit"
    } else {
        "ok"
    };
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
        remaining,
        state: state.to_owned(),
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
    let owner: String = sqlx::query_scalar(
        "SELECT created_by FROM projects WHERE id=$1 AND org_id=$2",
    )
    .bind(project_id)
    .bind(org_id)
    .fetch_one(&mut **tx)
    .await?;
    if owner != input.owner_id {
        return Err(CostError::NotOwner);
    }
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
    record_budget_revision(tx, org_id, project_id, &row).await?;
    bump_project(tx, org_id, project_id).await?;
    budget_dto(row, Usage { spent: 0, reserved: 0, unknown: 0 }, at)
}

async fn record_budget_revision(
    tx: &mut Transaction<'_, Postgres>, org_id: &str, project_id: Uuid, row: &BudgetRow,
) -> Result<(), sqlx::Error> {
    sqlx::query("INSERT INTO public.factory_cost_budget_history (budget_id,org_id,project_id,revision,limit_amount,recorded_at) VALUES ($1,$2,$3,$4,$5,$6)")
        .bind(row.id).bind(org_id).bind(project_id).bind(row.revision).bind(row.limit_amount).bind(row.updated_at)
        .execute(&mut **tx).await?;
    Ok(())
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
        let (period_from, period_to) = period_bounds(&row.period, at)?;
        let unit = match row.unit.as_str() {
            "microUsd" => Unit::Money,
            "calls" => Unit::Calls,
            _ => return Err(CostError::EnforcementUnavailable),
        };
        let limit = row.limit_amount;
        let current = usage(tx, MatchingBudget { id: row.id, unit, period_from, period_to, limit }).await?;
        result.push(budget_dto(row, current, at)?);
    }
    Ok(result)
}

pub async fn read_budget_window(
    tx: &mut Transaction<'_, Postgres>,
    org_id: &str,
    project_id: Uuid,
    period_from: Timestamp,
    period_to: Timestamp,
) -> Result<Vec<CostBudget>, CostError> {
    if period_from >= period_to {
        return Err(CostError::InvalidInput);
    }
    let project: Option<String> = sqlx::query_scalar(
        "SELECT created_by FROM projects WHERE org_id=$1 AND id=$2",
    )
    .bind(org_id)
    .bind(project_id)
    .fetch_optional(&mut **tx)
    .await?;
    if project.is_none() {
        return Err(CostError::NotFound);
    }
    let rows = sqlx::query_as::<_, BudgetRow>(
        "SELECT id,goal_id,tier,unit,period,limit_amount,revision,updated_at \
         FROM factory_cost_budgets WHERE org_id=$1 AND project_id=$2 \
         ORDER BY created_at,id LIMIT 100",
    )
    .bind(org_id)
    .bind(project_id)
    .fetch_all(&mut **tx)
    .await?;
    let mut result = Vec::with_capacity(rows.len());
    for row in rows {
        let unit = match row.unit.as_str() {
            "microUsd" => Unit::Money,
            "calls" => Unit::Calls,
            _ => return Err(CostError::EnforcementUnavailable),
        };
        let current = usage(tx, MatchingBudget {
            id: row.id,
            unit,
            period_from,
            period_to,
            limit: row.limit_amount,
        }).await?;
        result.push(budget_window_dto(row, current, period_from, period_to)?);
    }
    Ok(result)
}

pub(super) async fn agent_unknown_calls(
    tx: &mut Transaction<'_, Postgres>,
    org_id: &str,
    project_id: Uuid,
    goal_id: Option<&str>,
    tier: &str,
    from: Timestamp,
    to: Timestamp,
) -> Result<i64, CostError> {
    let recorded: bool = sqlx::query_scalar("SELECT to_regclass('factory_agent_calls') IS NOT NULL")
        .fetch_one(&mut **tx)
        .await?;
    if !recorded {
        return Ok(0);
    }
    Ok(sqlx::query_scalar(
        "SELECT count(*)::bigint FROM factory_agent_calls c \
         JOIN factory_cost_budgets b ON b.id=c.budget_id \
         WHERE b.org_id=$1 AND b.project_id=$2 AND b.goal_id IS NOT DISTINCT FROM $3 AND b.tier=$4 \
           AND c.state='expired' AND c.requested_at>=$5 AND c.requested_at<$6",
    )
    .bind(org_id)
    .bind(project_id)
    .bind(goal_id)
    .bind(tier)
    .bind(to_db(from)?)
    .bind(to_db(to)?)
    .fetch_one(&mut **tx)
    .await?)
}

pub async fn read_project_budgets(
    tx: &mut Transaction<'_, Postgres>,
    org_id: &str,
    project_id: Uuid,
    at: Timestamp,
) -> Result<Vec<BudgetSnapshot>, CostError> {
    let budgets = list_budgets(tx, org_id, project_id, at).await?;
    let mut result = Vec::with_capacity(budgets.len());
    for budget in budgets {
        let (from, to) = period_bounds(&budget.period, at)?;
        let unknown_calls: i64 = sqlx::query_scalar(
            "SELECT count(*)::bigint FROM factory_cost_calls c JOIN factory_cost_budgets b ON b.id=c.budget_id \
             WHERE b.org_id=$1 AND b.project_id=$2 AND b.goal_id IS NOT DISTINCT FROM $3 AND b.tier=$4 \
               AND c.state='expired' AND c.requested_at>=$5 AND c.requested_at<$6",
        )
        .bind(org_id)
        .bind(project_id)
        .bind(&budget.goal_id)
        .bind(&budget.tier)
        .bind(to_db(from)?)
        .bind(to_db(to)?)
        .fetch_one(&mut **tx)
        .await?;
        let unknown_calls = unknown_calls.saturating_add(
            agent_unknown_calls(
                tx,
                org_id,
                project_id,
                budget.goal_id.as_deref(),
                &budget.tier,
                from,
                to,
            )
            .await?,
        );
        result.push(BudgetSnapshot {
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
            state: budget.state.clone(),
            unknown_calls,
            updated_at: budget.updated_at,
        });
    }
    Ok(result)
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
    let (period_from, period_to) = period_bounds(&row.period, at)?;
    let unit = match row.unit.as_str() {
        "microUsd" => Unit::Money,
        "calls" => Unit::Calls,
        _ => return Err(CostError::EnforcementUnavailable),
    };
    let current = usage(tx, MatchingBudget { id, unit, period_from, period_to, limit: row.limit_amount }).await?;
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
    if limit_amount <= 0 || expected_revision <= 0 {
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
    let (period_from, period_to) = period_bounds(&row.period, at)?;
    let unit = match existing.1.as_str() {
        "microUsd" => Unit::Money,
        "calls" => Unit::Calls,
        _ => return Err(CostError::EnforcementUnavailable),
    };
    let current = usage(tx, MatchingBudget { id, unit, period_from, period_to, limit: limit_amount }).await?;
    if current.spent.saturating_add(current.reserved) > limit_amount {
        return Err(CostError::InvalidInput);
    }
    record_budget_revision(tx, org_id, project_id, &row).await?;
    bump_project(tx, org_id, project_id).await?;
    budget_dto(row, current, at)
}

pub(super) async fn matching_budgets(
    tx: &mut Transaction<'_, Postgres>,
    identity: &AttemptIdentity,
    context: DispatchCostContext<'_>,
) -> Result<Vec<MatchingBudget>, CostError> {
    let missing_scope: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM factory_cost_budgets WHERE org_id=$1 AND project_id=$2 AND tier=$3 AND goal_id IS NOT NULL) AND NOT EXISTS (SELECT 1 FROM factory_board_items WHERE org_id=$1 AND factory_project_id=$2::text AND work_item_id=$4 AND NULLIF(metadata->>'objectiveId','') IS NOT NULL)")
        .bind(&identity.org_id).bind(context.project_id).bind(context.tier).bind(&identity.work_item_id)
        .fetch_one(&mut **tx).await?;
    if missing_scope { return Err(CostError::EnforcementUnavailable); }
    let rows = sqlx::query_as::<_, (Uuid, String, String, i64)>(
        "SELECT id,unit,period,limit_amount FROM factory_cost_budgets \
         WHERE org_id=$1 AND project_id=$2 AND tier=$3 AND (goal_id IS NULL OR goal_id IN \
           (SELECT metadata->>'objectiveId' FROM factory_board_items WHERE org_id=$1 AND factory_project_id=$2::text AND work_item_id=$4)) ORDER BY id FOR UPDATE",
    )
    .bind(&identity.org_id)
    .bind(context.project_id)
    .bind(context.tier)
    .bind(&identity.work_item_id)
    .fetch_all(&mut **tx)
    .await?;
    let mut result = Vec::with_capacity(rows.len());
    for (id, unit, period, limit) in rows {
        let unit = match unit.as_str() {
            "microUsd" => Unit::Money,
            "calls" => Unit::Calls,
            _ => return Err(CostError::EnforcementUnavailable),
        };
        let (period_from, period_to) = period_bounds(&period, context.at)?;
        result.push(MatchingBudget { id, unit, period_from, period_to, limit });
    }
    Ok(result)
}

pub async fn authorize_dispatch_in(
    tx: &mut Transaction<'_, Postgres>,
    identity: &AttemptIdentity,
    context: DispatchCostContext<'_>,
) -> Result<(), CostError> {
    let approval = consume_approval(tx, identity, context).await?;
    authorize_dispatch_with_approvals_in(tx, identity, context, approval.into_iter().collect()).await
}

pub(super) async fn authorize_dispatch_with_approvals_in(
    tx: &mut Transaction<'_, Postgres>,
    identity: &AttemptIdentity,
    context: DispatchCostContext<'_>,
    approvals: Vec<ConsumedApproval>,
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
    if !context.approval_id.is_nil() {
        let controlled: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM factory_cost_budgets \
             WHERE org_id=$1 AND project_id=$2 AND tier=$3)",
        )
        .bind(&identity.org_id)
        .bind(context.project_id)
        .bind(context.tier)
        .fetch_one(&mut **tx)
        .await?;
        if !controlled {
            return Err(CostError::NotFound);
        }
    }
    let mut budgets = matching_budgets(tx, identity, context).await?;
    for approval in approvals {
        let budget = budgets.iter_mut().find(|budget| budget.id == approval.budget_id).ok_or(CostError::NotFound)?;
        if budget.limit != approval.current_limit {
            return Err(CostError::RevisionConflict);
        }
        budget.limit = approval.requested_limit;
    }
    if budgets.is_empty() {
        return Ok(());
    }
    for budget in &budgets {
        let current = usage(tx, *budget).await?;
        let amount = if budget.unit == Unit::Money { context.grant_microusd } else { 1 };
        if amount <= 0 || current.spent.saturating_add(current.reserved).saturating_add(amount) > budget.limit {
            return Err(if amount <= 0 { CostError::InvalidInput } else { CostError::LimitExceeded });
        }
    }
    sqlx::query(
        "INSERT INTO factory_cost_dispatch_context \
         (pending_start_id,work_item_generation,attempt_ordinal,org_id,project_id,work_item_id,role,tier,requested_by,owner_id,approval_id,provider,model,grant_microusd,admitted_at) \
         VALUES ($1::uuid,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15)",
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
    .bind(context.provider)
    .bind(context.model)
    .bind(context.grant_microusd)
    .bind(to_db(context.at)?)
    .execute(&mut **tx)
    .await?;
    for budget in &budgets {
        if budget.unit == Unit::Money {
            ensure_attempt_grant_in(tx, identity, *budget, context.grant_microusd).await?;
        }
    }
    Ok(())
}

pub(super) async fn dispatch_context(
    tx: &mut Transaction<'_, Postgres>,
    identity: &AttemptIdentity,
) -> Result<Option<(Uuid, String, String, Timestamp, String, String, i64)>, CostError> {
    let row = sqlx::query_as(
        "SELECT project_id,tier,role,admitted_at,provider,model,grant_microusd FROM factory_cost_dispatch_context \
         WHERE pending_start_id=$1::uuid AND work_item_generation=$2 AND attempt_ordinal=$3 AND org_id=$4",
    )
    .bind(&identity.pending_start_id)
    .bind(identity.work_item_generation)
    .bind(identity.attempt_ordinal)
    .bind(&identity.org_id)
    .fetch_optional(&mut **tx)
    .await?;
    row.map(|(project_id, tier, role, at, provider, model, grant): (
        Uuid,
        String,
        String,
        DateTime<Utc>,
        String,
        String,
        i64,
    )| {
        Ok((project_id, tier, role, from_db(at)?, provider, model, grant))
    }).transpose()
}

pub(super) async fn ensure_attempt_grant_in(
    tx: &mut Transaction<'_, Postgres>,
    identity: &AttemptIdentity,
    budget: MatchingBudget,
    amount: i64,
) -> Result<(), CostError> {
    if amount <= 0 {
        return Err(CostError::InvalidInput);
    }
    let remaining = sqlx::query_scalar::<_, i64>(
        "SELECT remaining FROM factory_cost_attempt_grants \
         WHERE budget_id=$1 AND pending_start_id=$2::uuid AND work_item_generation=$3 \
           AND attempt_ordinal=$4 AND period_from=$5 AND period_to=$6 FOR UPDATE",
    )
    .bind(budget.id)
    .bind(&identity.pending_start_id)
    .bind(identity.work_item_generation)
    .bind(identity.attempt_ordinal)
    .bind(to_db(budget.period_from)?)
    .bind(to_db(budget.period_to)?)
    .fetch_optional(&mut **tx)
    .await?;
    if let Some(remaining) = remaining {
        if remaining < amount {
            return Err(CostError::LimitExceeded);
        }
        return Ok(());
    }
    let current = usage(tx, budget).await?;
    if current.spent.saturating_add(current.reserved).saturating_add(amount) > budget.limit {
        return Err(CostError::LimitExceeded);
    }
    sqlx::query(
        "INSERT INTO factory_cost_attempt_grants \
         (budget_id,pending_start_id,work_item_generation,attempt_ordinal,period_from,period_to,amount,remaining) \
         VALUES ($1,$2::uuid,$3,$4,$5,$6,$7,$7) ON CONFLICT DO NOTHING",
    )
    .bind(budget.id)
    .bind(&identity.pending_start_id)
    .bind(identity.work_item_generation)
    .bind(identity.attempt_ordinal)
    .bind(to_db(budget.period_from)?)
    .bind(to_db(budget.period_to)?)
    .bind(amount)
    .execute(&mut **tx)
    .await?;
    Ok(())
}
