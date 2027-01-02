use jiff::Timestamp;
use serde::Serialize;
use sqlx::{Postgres, Transaction, types::chrono::{DateTime, Utc}};
use uuid::Uuid;

use super::work_item_funding::AttemptIdentity;

const MIGRATION: &str = include_str!("../../../../migrations/0440-cost-controls.sql");
const BUDGET_COLUMNS: &str = "id,goal_id,tier,unit,period,limit_amount,spent,reserved,revision,updated_at";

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
    spent: i64,
    reserved: i64,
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
    let zoned = at.to_zoned(zone);
    let date = zoned.date();
    let (start, end) = match period {
        "daily" => (date, date.tomorrow().map_err(|_| CostError::InvalidInput)?),
        "weekly" => {
            let weekday = date.weekday();
            let start = date
                .checked_sub(jiff::Span::new().days(i64::from(weekday.to_monday_zero())))
                .map_err(|_| CostError::InvalidInput)?;
            (start, start.checked_add(jiff::Span::new().weeks(1)).map_err(|_| CostError::InvalidInput)?)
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
    Ok((
        start.to_zoned(zone).timestamp(),
        end.to_zoned(zone).timestamp(),
    ))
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

pub async fn create_budget(
    tx: &mut Transaction<'_, Postgres>,
    org_id: &str,
    project_id: Uuid,
    input: &BudgetInput,
) -> Result<CostBudget, CostError> {
    validate_budget(input)?;
    lock_project(tx, org_id, project_id).await?;
    let row = sqlx::query_as::<_, BudgetRow>(&format!(
        "INSERT INTO factory_cost_budgets (id,org_id,project_id,owner_id,goal_id,tier,unit,period,limit_amount) \
         VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9) RETURNING {BUDGET_COLUMNS}"
    ))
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
    budget_dto(row, input.period.as_str(), Timestamp::now()).await
}

async fn budget_dto(
    row: BudgetRow,
    period: &str,
    at: Timestamp,
) -> Result<CostBudget, CostError> {
    let (period_from, period_to) = period_bounds(period, at)?;
    Ok(CostBudget {
        id: row.id,
        goal_id: row.goal_id,
        tier: row.tier,
        unit: row.unit,
        period: row.period,
        period_from,
        period_to,
        limit_amount: row.limit_amount,
        spent: Some(row.spent),
        reserved: row.reserved,
        remaining: Some((row.limit_amount - row.spent - row.reserved).max(0)),
        revision: row.revision,
        updated_at: from_db(row.updated_at)?,
    })
}

pub async fn list_budgets(
    tx: &mut Transaction<'_, Postgres>,
    org_id: &str,
    project_id: Uuid,
    at: Timestamp,
) -> Result<Vec<CostBudget>, CostError> {
    let rows = sqlx::query_as::<_, BudgetRow>(&format!(
        "SELECT {BUDGET_COLUMNS} FROM factory_cost_budgets WHERE org_id=$1 AND project_id=$2 ORDER BY created_at,id"
    ))
    .bind(org_id)
    .bind(project_id)
    .fetch_all(&mut **tx)
    .await?;
    let mut budgets = Vec::with_capacity(rows.len());
    for row in rows {
        let period = row.period.clone();
        budgets.push(budget_dto(row, &period, at).await?);
    }
    Ok(budgets)
}

pub async fn read_project_budgets(
    tx: &mut Transaction<'_, Postgres>,
    org_id: &str,
    project_id: Uuid,
    at: Timestamp,
) -> Result<Vec<BudgetSnapshot>, CostError> {
    let rows = sqlx::query_as::<_, BudgetRow>(&format!(
        "SELECT {BUDGET_COLUMNS} FROM factory_cost_budgets WHERE org_id=$1 AND project_id=$2 ORDER BY created_at,id"
    ))
    .bind(org_id)
    .bind(project_id)
    .fetch_all(&mut **tx)
    .await?;
    let mut result = Vec::with_capacity(rows.len());
    for row in rows {
        let (period_from, period_to) = period_bounds(&row.period, at)?;
        let unknown_calls: i64 = sqlx::query_scalar(
            "SELECT count(*)::bigint FROM factory_cost_call_reservations r \
             JOIN factory_work_item_funding_tickets t ON t.ticket_id=r.ticket_id \
             WHERE r.org_id=$1 AND r.project_id=$2 AND r.budget_id=$3 \
               AND t.created_at>=$4 AND t.created_at<$5 AND t.actual_microusd IS NULL",
        )
        .bind(org_id)
        .bind(project_id)
        .bind(row.id)
        .bind(to_db(period_from)?)
        .bind(to_db(period_to)?)
        .fetch_one(&mut **tx)
        .await?;
        let complete = unknown_calls == 0;
        let used = row.spent + row.reserved;
        result.push(BudgetSnapshot {
            goal_id: row.goal_id,
            tier: row.tier,
            unit: row.unit,
            period_from,
            period_to,
            period: row.period,
            limit_amount: row.limit_amount,
            spent: complete.then_some(row.spent),
            reserved: row.reserved,
            remaining: complete.then_some((row.limit_amount - used).max(0)),
            state: if used >= row.limit_amount {
                "exhausted".to_owned()
            } else if used * 5 >= row.limit_amount * 4 {
                "near_limit".to_owned()
            } else {
                "active".to_owned()
            },
            unknown_calls,
            updated_at: from_db(row.updated_at)?,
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
    let row = sqlx::query_as::<_, BudgetRow>(&format!(
        "SELECT {BUDGET_COLUMNS} FROM factory_cost_budgets WHERE id=$1 AND org_id=$2 AND project_id=$3"
    ))
    .bind(id)
    .bind(org_id)
    .bind(project_id)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(CostError::NotFound)?;
    let period = row.period.clone();
    budget_dto(row, &period, at).await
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
    let revision = lock_project(tx, org_id, project_id).await?;
    if revision != expected_revision {
        return Err(CostError::RevisionConflict);
    }
    let row = sqlx::query_as::<_, BudgetRow>(&format!(
        "UPDATE factory_cost_budgets b SET limit_amount=$5,revision=revision+1,updated_at=clock_timestamp() \
         FROM factory_cost_budgets owned WHERE b.id=owned.id AND b.id=$1 AND b.org_id=$2 AND b.project_id=$3 \
           AND owned.owner_id=$4 AND b.limit_amount>0 AND b.spent+b.reserved<=$5 \
         RETURNING b.id,b.goal_id,b.tier,b.unit,b.period,b.limit_amount,b.spent,b.reserved,b.revision,b.updated_at"
    ))
    .bind(id)
    .bind(org_id)
    .bind(project_id)
    .bind(actor)
    .bind(limit_amount)
    .fetch_optional(&mut **tx)
    .await?;
    let Some(row) = row else {
        let exists: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM factory_cost_budgets WHERE id=$1 AND org_id=$2 AND project_id=$3)",
        )
        .bind(id)
        .bind(org_id)
        .bind(project_id)
        .fetch_one(&mut **tx)
        .await?;
        return Err(if exists { CostError::NotOwner } else { CostError::NotFound });
    };
    bump_project(tx, org_id, project_id).await?;
    let period = row.period.clone();
    budget_dto(row, &period, at).await
}

#[derive(Clone, Copy, Debug)]
struct MatchingBudget {
    id: Uuid,
    unit_index: usize,
}

async fn matching_budgets(
    tx: &mut Transaction<'_, Postgres>,
    identity: &AttemptIdentity,
    context: DispatchCostContext<'_>,
) -> Result<Vec<MatchingBudget>, CostError> {
    let rows = sqlx::query_as::<_, (Uuid, String, String)>(
        "SELECT id,unit,tier FROM factory_cost_budgets \
         WHERE org_id=$1 AND project_id=$2 AND goal_id IS NULL AND tier=$3 ORDER BY id FOR UPDATE",
    )
    .bind(&identity.org_id)
    .bind(context.project_id)
    .bind(context.tier)
    .fetch_all(&mut **tx)
    .await?;
    let goal_scoped: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM factory_cost_budgets WHERE org_id=$1 AND project_id=$2 AND goal_id IS NOT NULL AND tier=$3)",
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
    for (id, unit, _) in rows {
        let unit_index = match unit.as_str() {
            "microUsd" => 0,
            "calls" => 1,
            "milliGpuHours" => return Err(CostError::EnforcementUnavailable),
            _ => return Err(CostError::EnforcementUnavailable),
        };
        result.push(MatchingBudget { id, unit_index });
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
        "SELECT EXISTS(SELECT 1 FROM factory_cost_attempt_grants g JOIN factory_cost_budgets b ON b.id=g.budget_id \
         WHERE g.pending_start_id=$1::uuid AND g.work_item_generation=$2 AND g.attempt_ordinal=$3 AND b.org_id=$4 AND b.project_id=$5)",
    )
    .bind(&identity.pending_start_id)
    .bind(identity.work_item_generation)
    .bind(identity.attempt_ordinal)
    .bind(&identity.org_id)
    .bind(project_id)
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
        let (unit, amount): (String, i64) = sqlx::query_as(
            "SELECT unit,CASE unit WHEN 'microUsd' THEN $2 ELSE 1 END FROM factory_cost_budgets \
             WHERE id=$1 AND spent+reserved+CASE unit WHEN 'microUsd' THEN $2 ELSE 1 END>limit_amount",
        )
        .bind(budget.id)
        .bind(grant)
        .fetch_optional(&mut **tx)
        .await?
        .unwrap_or_else(|| (String::new(), 0));
        if unit.is_empty() {
            continue;
        }
        let requested_limit = sqlx::query_scalar::<_, i64>(
            "SELECT limit_amount FROM factory_cost_budgets WHERE id=$1",
        )
        .bind(budget.id)
        .fetch_one(&mut **tx)
        .await?;
        let requested_limit = requested_limit.saturating_add(amount);
        sqlx::query(
            "INSERT INTO factory_cost_approvals \
             (id,org_id,project_id,budget_id,pending_start_id,work_item_id,requested_by,owner_id,requested_limit,reason,expires_at) \
             VALUES ($1,$2,$3,$4,$5::uuid,$6,$7,$8,$9,$10,$11) ON CONFLICT DO NOTHING",
        )
        .bind(context.approval_id)
        .bind(&identity.org_id)
        .bind(project_id)
        .bind(budget.id)
        .bind(&identity.pending_start_id)
        .bind(&identity.work_item_id)
        .bind(context.requested_by)
        .bind(context.owner_id)
        .bind(requested_limit)
        .bind("Cost budget exhausted before dispatch")
        .bind(to_db(Timestamp::from_second(context.at.as_second() + 604_800).map_err(|_| CostError::InvalidInput)?)?)
        .execute(&mut **tx)
        .await?;
        return Err(CostError::LimitExceeded);
    }
    for budget in &budgets {
        let amount = if budget.unit_index == 0 { grant } else { 1 };
        let changed = sqlx::query(
            "UPDATE factory_cost_budgets SET reserved=reserved+$2,updated_at=clock_timestamp() \
             WHERE id=$1 AND org_id=$3 AND project_id=$4 AND spent+reserved+$2<=limit_amount",
        )
        .bind(budget.id)
        .bind(amount)
        .bind(&identity.org_id)
        .bind(project_id)
        .execute(&mut **tx)
        .await?
        .rows_affected();
        if changed != 1 {
            return Err(CostError::LimitExceeded);
        }
        if budget.unit_index == 0 {
            sqlx::query(
                "INSERT INTO factory_cost_attempt_grants \
                 (budget_id,pending_start_id,work_item_generation,attempt_ordinal,amount,remaining) \
                 VALUES ($1,$2::uuid,$3,$4,$5,$5)",
            )
            .bind(budget.id)
            .bind(&identity.pending_start_id)
            .bind(identity.work_item_generation)
            .bind(identity.attempt_ordinal)
            .bind(amount)
            .execute(&mut **tx)
            .await?;
        }
    }
    let _ = context.role;
    Ok(())
}

pub async fn reserve_provider_call_in(
    tx: &mut Transaction<'_, Postgres>,
    identity: &AttemptIdentity,
    call_number: i64,
    max_microusd: i64,
    provider: &str,
    model: &str,
) -> Result<(), CostError> {
    if !installed(tx).await? {
        return Ok(());
    }
    let project_id = Uuid::parse_str(&identity.factory_project_id).map_err(|_| CostError::InvalidInput)?;
    let budgets = sqlx::query_as::<_, (Uuid, String)>(
        "SELECT b.id,b.unit FROM factory_cost_budgets b \
         JOIN factory_cost_attempt_grants g ON g.budget_id=b.id \
         WHERE g.pending_start_id=$1::uuid AND g.work_item_generation=$2 AND g.attempt_ordinal=$3 \
           AND b.org_id=$4 AND b.project_id=$5 AND b.unit='microUsd' ORDER BY b.id FOR UPDATE",
    )
    .bind(&identity.pending_start_id)
    .bind(identity.work_item_generation)
    .bind(identity.attempt_ordinal)
    .bind(&identity.org_id)
    .bind(project_id)
    .fetch_all(&mut **tx)
    .await?;
    let call_budgets = sqlx::query_as::<_, Uuid>(
        "SELECT b.id FROM factory_cost_budgets b JOIN factory_run_bindings rb \
           ON rb.id=(SELECT binding_id FROM factory_pending_starts WHERE id=$1::uuid) \
         WHERE b.org_id=$2 AND b.project_id=$3 AND b.goal_id IS NULL AND b.unit='calls' \
           AND b.tier=(SELECT tier FROM factory_cost_budgets WHERE id=b.id) ORDER BY b.id FOR UPDATE",
    )
    .bind(&identity.pending_start_id)
    .bind(&identity.org_id)
    .bind(project_id)
    .fetch_all(&mut **tx)
    .await?;
    let _ = (call_number, provider, model, call_budgets);
    for (budget_id, _) in budgets {
        let changed = sqlx::query(
            "UPDATE factory_cost_attempt_grants SET remaining=remaining-$5 \
             WHERE budget_id=$1 AND pending_start_id=$2::uuid AND work_item_generation=$3 \
               AND attempt_ordinal=$4 AND remaining>=$5",
        )
        .bind(budget_id)
        .bind(&identity.pending_start_id)
        .bind(identity.work_item_generation)
        .bind(identity.attempt_ordinal)
        .bind(max_microusd)
        .execute(&mut **tx)
        .await?
        .rows_affected();
        if changed != 1 {
            return Err(CostError::LimitExceeded);
        }
    }
    Ok(())
}

pub async fn attach_provider_call_in(
    tx: &mut Transaction<'_, Postgres>,
    ticket_id: &str,
    identity: &AttemptIdentity,
    call_number: i64,
) -> Result<(), CostError> {
    if !installed(tx).await? {
        return Ok(());
    }
    let project_id = Uuid::parse_str(&identity.factory_project_id).map_err(|_| CostError::InvalidInput)?;
    let grants = sqlx::query_as::<_, (Uuid, i64)>(
        "SELECT budget_id,amount-remaining FROM factory_cost_attempt_grants \
         WHERE pending_start_id=$1::uuid AND work_item_generation=$2 AND attempt_ordinal=$3 FOR UPDATE",
    )
    .bind(&identity.pending_start_id)
    .bind(identity.work_item_generation)
    .bind(identity.attempt_ordinal)
    .fetch_all(&mut **tx)
    .await?;
    let reserved: i64 = sqlx::query_scalar(
        "SELECT reserved_microusd FROM factory_work_item_funding_tickets WHERE ticket_id=$1::uuid",
    )
    .bind(ticket_id)
    .fetch_one(&mut **tx)
    .await?;
    for (budget_id, _) in grants {
        sqlx::query(
            "INSERT INTO factory_cost_call_reservations \
             (budget_id,ticket_id,org_id,project_id,pending_start_id,work_item_generation,attempt_ordinal,call_number,work_item_id,unit,amount,remaining) \
             SELECT $1,$2::uuid,$3,$4,$5::uuid,$6,$7,$8,$9,'microUsd',$10,g.remaining \
             FROM factory_cost_attempt_grants g WHERE g.budget_id=$1 AND g.pending_start_id=$5::uuid \
               AND g.work_item_generation=$6 AND g.attempt_ordinal=$7",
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
        .bind(reserved)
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
    let rows = sqlx::query_as::<_, (Uuid, i64, i64, String)>(
        "SELECT budget_id,amount,remaining,unit FROM factory_cost_call_reservations WHERE ticket_id=$1::uuid FOR UPDATE",
    )
    .bind(ticket_id)
    .fetch_all(&mut **tx)
    .await?;
    let reserved: i64 = sqlx::query_scalar(
        "SELECT reserved_microusd FROM factory_work_item_funding_tickets WHERE ticket_id=$1::uuid",
    )
    .bind(ticket_id)
    .fetch_one(&mut **tx)
    .await?;
    for (budget_id, amount, remaining, unit) in rows {
        if unit == "calls" {
            sqlx::query(
                "UPDATE factory_cost_budgets SET reserved=reserved-$2,spent=spent+$2,updated_at=clock_timestamp() WHERE id=$1",
            )
            .bind(budget_id)
            .bind(amount)
            .execute(&mut **tx)
            .await?;
        } else {
            let release = if attempt_active { actual_microusd } else { reserved };
            sqlx::query(
                "UPDATE factory_cost_budgets SET reserved=reserved-$2,spent=spent+$3,updated_at=clock_timestamp() \
                 WHERE id=$1 AND reserved>=$2",
            )
            .bind(budget_id)
            .bind(release)
            .bind(actual_microusd)
            .execute(&mut **tx)
            .await?;
            let _ = (amount, remaining);
        }
        sqlx::query("DELETE FROM factory_cost_call_reservations WHERE budget_id=$1 AND ticket_id=$2::uuid")
            .bind(budget_id)
            .bind(ticket_id)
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
) -> Result<(), CostError> {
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
            "UPDATE factory_cost_budgets SET reserved=reserved-$2,updated_at=clock_timestamp() WHERE id=$1 AND reserved>=$2",
        )
        .bind(budget_id)
        .bind(release)
        .execute(&mut **tx)
        .await?;
        sqlx::query(
            "DELETE FROM factory_cost_attempt_grants WHERE budget_id=$1 AND pending_start_id=$2::uuid \
             AND work_item_generation=$3 AND attempt_ordinal=$4",
        )
        .bind(budget_id)
        .bind(pending_start_id)
        .bind(generation)
        .bind(ordinal)
        .execute(&mut **tx)
        .await?;
    }
    Ok(())
}
