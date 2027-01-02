use jiff::Timestamp;
use serde::Serialize;
use sqlx::{Postgres, Transaction, types::chrono::{DateTime, Utc}};
use uuid::Uuid;

const MIGRATION: &str = include_str!("../../../../migrations/0440-cost-controls.sql");
pub const MIN_RECOMMENDATION_SAMPLES: i64 = 5;
const BUDGET_COLUMNS: &str = "id, goal_id, role, tier, period_from, period_to, unit, limit_amount, spent, reserved, revision, updated_at";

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
    LimitExceeded(Uuid),
    #[error("budget scope cannot be enforced")]
    EnforcementUnavailable,
    #[error("model is not eligible")]
    IneligibleModel,
    #[error("insufficient run evidence")]
    InsufficientEvidence,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CostBudget {
    pub id: Uuid,
    pub goal_id: Option<String>,
    pub role: String,
    pub tier: String,
    pub period_from: Timestamp,
    pub period_to: Timestamp,
    pub unit: String,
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
    role: String,
    tier: String,
    period_from: DateTime<Utc>,
    period_to: DateTime<Utc>,
    unit: String,
    limit_amount: i64,
    spent: i64,
    reserved: i64,
    revision: i64,
    updated_at: DateTime<Utc>,
}

impl BudgetRow {
    fn into_budget(self) -> Result<CostBudget, CostError> {
        let remaining = (self.limit_amount - self.spent - self.reserved).max(0);
        Ok(CostBudget {
            id: self.id,
            goal_id: self.goal_id,
            role: self.role,
            tier: self.tier,
            period_from: from_db(self.period_from)?,
            period_to: from_db(self.period_to)?,
            unit: self.unit,
            limit_amount: self.limit_amount,
            spent: Some(self.spent),
            reserved: self.reserved,
            remaining: Some(remaining),
            revision: self.revision,
            updated_at: from_db(self.updated_at)?,
        })
    }
}

fn to_db(value: Timestamp) -> Result<DateTime<Utc>, CostError> {
    DateTime::from_timestamp(value.as_second(), value.subsec_nanosecond())
        .ok_or(CostError::InvalidInput)
}

fn from_db(value: DateTime<Utc>) -> Result<Timestamp, CostError> {
    Timestamp::new(value.timestamp(), value.timestamp_subsec_nanos())
        .map_err(|_| CostError::InvalidInput)
}

#[derive(Clone, Debug)]
pub struct BudgetInput {
    pub id: Uuid,
    pub owner_id: String,
    pub goal_id: Option<String>,
    pub role: String,
    pub tier: String,
    pub period_from: Timestamp,
    pub period_to: Timestamp,
    pub unit: String,
    pub limit_amount: i64,
}

#[derive(Clone, Debug)]
pub struct ApprovalInput {
    pub id: Uuid,
    pub budget_id: Uuid,
    pub pending_start_id: Uuid,
    pub work_item_id: String,
    pub requested_by: String,
    pub owner_id: String,
    pub amount: i64,
    pub reason: String,
    pub expires_at: Timestamp,
    pub revision: i64,
}

#[derive(Clone, Debug)]
pub struct BudgetRefusal {
    pub budget_id: Uuid,
    pub pending_start_id: Uuid,
    pub work_item_id: String,
    pub requested_by: String,
    pub owner_id: String,
    pub amount: i64,
    pub revision: i64,
}

#[derive(Clone, Debug)]
pub struct BudgetSnapshot {
    pub goal_id: Option<String>,
    pub tier: String,
    pub role: String,
    pub period_from: Timestamp,
    pub period_to: Timestamp,
    pub unit: String,
    pub limit_amount: i64,
    pub spent: Option<i64>,
    pub reserved: i64,
    pub remaining: Option<i64>,
    pub state: String,
    pub unknown_calls: i64,
    pub updated_at: Timestamp,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CostApproval {
    pub id: Uuid,
    pub budget_id: Uuid,
    pub pending_start_id: Uuid,
    pub work_item_id: String,
    pub requested_by: String,
    pub owner_id: String,
    pub amount: i64,
    pub reason: String,
    pub status: String,
    pub revision: i64,
    pub expires_at: Timestamp,
    pub decided_at: Option<Timestamp>,
    pub decided_by: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RoutingRecommendation {
    pub id: Uuid,
    pub role: String,
    pub from_provider: String,
    pub from_model: String,
    pub to_provider: String,
    pub to_model: String,
    pub sample_count: i64,
    pub tries: i64,
    pub escalations: i64,
    pub cost_per_outcome_micros: i64,
    pub status: String,
    pub revision: i64,
    pub reason: String,
}

#[derive(Clone, Debug)]
pub struct RecommendationInput {
    pub id: Uuid,
    pub owner_id: String,
    pub role: String,
    pub from_provider: String,
    pub from_model: String,
    pub to_provider: String,
    pub to_model: String,
    pub reason: String,
}

pub async fn ensure_schema_in(tx: &mut Transaction<'_, Postgres>) -> Result<(), sqlx::Error> {
    sqlx::raw_sql(MIGRATION).execute(&mut **tx).await
}

pub async fn create_budget(
    tx: &mut Transaction<'_, Postgres>,
    org_id: &str,
    project_id: Uuid,
    input: &BudgetInput,
) -> Result<CostBudget, CostError> {
    validate_budget(input)?;
    let row = sqlx::query_as::<_, BudgetRow>(&format!(
        "INSERT INTO factory_cost_budgets \
         (id, org_id, project_id, owner_id, goal_id, role, tier, period_from, period_to, unit, limit_amount) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11) RETURNING {BUDGET_COLUMNS}"
    ))
    .bind(input.id)
    .bind(org_id)
    .bind(project_id)
    .bind(&input.owner_id)
    .bind(&input.goal_id)
    .bind(&input.role)
    .bind(&input.tier)
    .bind(to_db(input.period_from)?)
    .bind(to_db(input.period_to)?)
    .bind(&input.unit)
    .bind(input.limit_amount)
    .fetch_one(&mut **tx)
    .await?;
    row.into_budget()
}

pub async fn list_budgets(
    tx: &mut Transaction<'_, Postgres>,
    org_id: &str,
    project_id: Uuid,
) -> Result<Vec<CostBudget>, CostError> {
    let rows = sqlx::query_as::<_, BudgetRow>(&format!(
        "SELECT {BUDGET_COLUMNS} FROM factory_cost_budgets WHERE org_id=$1 AND project_id=$2 ORDER BY created_at, id"
    ))
    .bind(org_id)
    .bind(project_id)
    .fetch_all(&mut **tx)
    .await?;
    rows.into_iter().map(BudgetRow::into_budget).collect()
}

pub async fn read_project_budgets(
    tx: &mut Transaction<'_, Postgres>,
    org_id: &str,
    project_id: Uuid,
    at: Timestamp,
) -> Result<Vec<BudgetSnapshot>, CostError> {
    let rows = sqlx::query_as::<_, BudgetUsageRow>(
        "SELECT b.goal_id, b.tier, b.role, b.period_from, b.period_to, b.unit, b.limit_amount, b.spent, b.reserved, b.updated_at, \
         (SELECT count(*)::bigint FROM factory_work_item_funding_tickets t \
          WHERE t.org_id=b.org_id AND t.factory_project_id=b.project_id::text \
            AND t.created_at>=b.period_from AND t.created_at<b.period_to \
            AND t.actual_microusd IS NULL) AS unknown_calls \
         FROM factory_cost_budgets b WHERE b.org_id=$1 AND b.project_id=$2 \
           AND b.period_from<=$3 AND b.period_to>$3 ORDER BY b.created_at, b.id",
    )
    .bind(org_id)
    .bind(project_id)
    .bind(to_db(at)?)
    .fetch_all(&mut **tx)
    .await?;
    rows.into_iter()
        .map(|row| {
            let complete = row.unknown_calls == 0;
            let remaining = (row.limit_amount - row.spent - row.reserved).max(0);
            Ok(BudgetSnapshot {
                goal_id: row.goal_id,
                tier: row.tier,
                role: row.role,
                period_from: from_db(row.period_from)?,
                period_to: from_db(row.period_to)?,
                unit: row.unit,
                limit_amount: row.limit_amount,
                spent: complete.then_some(row.spent),
                reserved: row.reserved,
                remaining: complete.then_some(remaining),
                state: if row.spent + row.reserved >= row.limit_amount {
                    "exhausted".to_owned()
                } else {
                    "active".to_owned()
                },
                unknown_calls: row.unknown_calls,
                updated_at: from_db(row.updated_at)?,
            })
        })
        .collect()
}

#[derive(sqlx::FromRow)]
struct BudgetUsageRow {
    goal_id: Option<String>,
    tier: String,
    role: String,
    period_from: DateTime<Utc>,
    period_to: DateTime<Utc>,
    unit: String,
    limit_amount: i64,
    spent: i64,
    reserved: i64,
    unknown_calls: i64,
    updated_at: DateTime<Utc>,
}

pub async fn update_budget(
    tx: &mut Transaction<'_, Postgres>,
    org_id: &str,
    project_id: Uuid,
    id: Uuid,
    actor: &str,
    expected_revision: i64,
    limit_amount: i64,
) -> Result<CostBudget, CostError> {
    if limit_amount <= 0 {
        return Err(CostError::InvalidInput);
    }
    require_budget_owner(tx, org_id, project_id, id, actor).await?;
    let row = sqlx::query_as::<_, BudgetRow>(&format!(
        "UPDATE factory_cost_budgets SET limit_amount=$5, revision=revision+1, updated_at=clock_timestamp() \
         WHERE id=$1 AND org_id=$2 AND project_id=$3 AND revision=$4 \
         RETURNING {BUDGET_COLUMNS}"
    ))
    .bind(id)
    .bind(org_id)
    .bind(project_id)
    .bind(expected_revision)
    .bind(limit_amount)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(CostError::RevisionConflict)?;
    let budget = row.into_budget()?;
    if limit_amount < budget.spent.unwrap_or_default() + budget.reserved {
        return Err(CostError::InvalidInput);
    }
    Ok(budget)
}

pub async fn delete_budget(
    tx: &mut Transaction<'_, Postgres>,
    org_id: &str,
    project_id: Uuid,
    id: Uuid,
    actor: &str,
    expected_revision: i64,
) -> Result<(), CostError> {
    require_budget_owner(tx, org_id, project_id, id, actor).await?;
    let changed = sqlx::query(
        "DELETE FROM factory_cost_budgets WHERE id=$1 AND org_id=$2 AND project_id=$3 AND revision=$4 \
         AND spent=0 AND reserved=0 AND NOT EXISTS (SELECT 1 FROM factory_cost_approvals a WHERE a.budget_id=$1)",
    )
    .bind(id)
    .bind(org_id)
    .bind(project_id)
    .bind(expected_revision)
    .execute(&mut **tx)
    .await?
    .rows_affected();
    if changed == 0 {
        return Err(CostError::RevisionConflict);
    }
    Ok(())
}

pub async fn get_budget(
    tx: &mut Transaction<'_, Postgres>,
    org_id: &str,
    project_id: Uuid,
    id: Uuid,
) -> Result<CostBudget, CostError> {
    sqlx::query_as::<_, BudgetRow>(&format!(
        "SELECT {BUDGET_COLUMNS} FROM factory_cost_budgets WHERE id=$1 AND org_id=$2 AND project_id=$3"
    ))
    .bind(id)
    .bind(org_id)
    .bind(project_id)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(CostError::NotFound)?
    .into_budget()
}

async fn require_budget_owner(
    tx: &mut Transaction<'_, Postgres>,
    org_id: &str,
    project_id: Uuid,
    id: Uuid,
    actor: &str,
) -> Result<(), CostError> {
    let owner: String = sqlx::query_scalar(
        "SELECT owner_id FROM factory_cost_budgets WHERE id=$1 AND org_id=$2 AND project_id=$3 FOR UPDATE",
    )
    .bind(id)
    .bind(org_id)
    .bind(project_id)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(CostError::NotFound)?;
    if owner == actor {
        Ok(())
    } else {
        Err(CostError::NotOwner)
    }
}

fn validate_budget(input: &BudgetInput) -> Result<(), CostError> {
    if input.limit_amount <= 0
        || input.period_to <= input.period_from
        || !matches!(input.unit.as_str(), "microusd" | "calls")
        || input.owner_id.is_empty()
        || input.owner_id.len() > 256
        || input.role.is_empty()
        || input.role.len() > 128
        || input.tier.is_empty()
        || input.tier.len() > 128
        || input.goal_id.as_ref().is_some_and(|id| id.is_empty() || id.len() > 256)
    {
        return Err(CostError::InvalidInput);
    }
    Ok(())
}

pub async fn create_approval(
    tx: &mut Transaction<'_, Postgres>,
    org_id: &str,
    project_id: Uuid,
    input: &ApprovalInput,
) -> Result<CostApproval, CostError> {
    if input.amount <= 0 || input.reason.is_empty() || input.reason.len() > 2048 {
        return Err(CostError::InvalidInput);
    }
    let existing = sqlx::query_scalar::<_, Uuid>(
        "SELECT id FROM factory_cost_approvals WHERE budget_id=$1 AND work_item_id=$2 AND status='pending'",
    )
    .bind(input.budget_id)
    .bind(&input.work_item_id)
    .fetch_optional(&mut **tx)
    .await?;
    if existing.is_some() {
        return Err(CostError::AlreadyDecided);
    }
    insert_approval(tx, org_id, project_id, input).await
}

async fn insert_approval(
    tx: &mut Transaction<'_, Postgres>,
    org_id: &str,
    project_id: Uuid,
    input: &ApprovalInput,
) -> Result<CostApproval, CostError> {
    let row = sqlx::query_as::<_, ApprovalRow>(
        "INSERT INTO factory_cost_approvals \
         (id, org_id, project_id, budget_id, pending_start_id, work_item_id, requested_by, owner_id, amount, reason, revision, expires_at) \
         VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12) \
         RETURNING id,budget_id,pending_start_id,work_item_id,requested_by,owner_id,amount,reason,status,revision,expires_at,decided_at,decided_by",
    )
    .bind(input.id)
    .bind(org_id)
    .bind(project_id)
    .bind(input.budget_id)
    .bind(input.pending_start_id)
    .bind(&input.work_item_id)
    .bind(&input.requested_by)
    .bind(&input.owner_id)
    .bind(input.amount)
    .bind(&input.reason)
    .bind(input.revision)
    .bind(to_db(input.expires_at)?)
    .fetch_one(&mut **tx)
    .await?;
    row.into_approval()
}

#[derive(sqlx::FromRow)]
struct ApprovalRow {
    id: Uuid,
    budget_id: Uuid,
    pending_start_id: Uuid,
    work_item_id: String,
    requested_by: String,
    owner_id: String,
    amount: i64,
    reason: String,
    status: String,
    revision: i64,
    expires_at: DateTime<Utc>,
    decided_at: Option<DateTime<Utc>>,
    decided_by: Option<String>,
}

impl ApprovalRow {
    fn into_approval(self) -> Result<CostApproval, CostError> {
        Ok(CostApproval {
            id: self.id,
            budget_id: self.budget_id,
            pending_start_id: self.pending_start_id,
            work_item_id: self.work_item_id,
            requested_by: self.requested_by,
            owner_id: self.owner_id,
            amount: self.amount,
            reason: self.reason,
            status: self.status,
            revision: self.revision,
            expires_at: from_db(self.expires_at)?,
            decided_at: self.decided_at.map(from_db).transpose()?,
            decided_by: self.decided_by,
        })
    }
}

pub async fn list_approvals(
    tx: &mut Transaction<'_, Postgres>,
    org_id: &str,
    project_id: Uuid,
) -> Result<Vec<CostApproval>, CostError> {
    let rows = sqlx::query_as::<_, ApprovalRow>(
        "SELECT id,budget_id,pending_start_id,work_item_id,requested_by,owner_id,amount,reason,status,revision,expires_at,decided_at,decided_by \
         FROM factory_cost_approvals WHERE org_id=$1 AND project_id=$2 ORDER BY created_at DESC,id",
    )
    .bind(org_id)
    .bind(project_id)
    .fetch_all(&mut **tx)
    .await?;
    rows.into_iter().map(ApprovalRow::into_approval).collect()
}

pub async fn decide_approval(
    tx: &mut Transaction<'_, Postgres>,
    org_id: &str,
    project_id: Uuid,
    id: Uuid,
    actor: &str,
    worker_user_id: Option<&str>,
    approve: bool,
    expected_revision: i64,
    at: Timestamp,
) -> Result<CostApproval, CostError> {
    let row = sqlx::query_as::<_, ApprovalRow>(
        "SELECT id,budget_id,pending_start_id,work_item_id,requested_by,owner_id,amount,reason,status,revision,expires_at,decided_at,decided_by \
         FROM factory_cost_approvals WHERE id=$1 AND org_id=$2 AND project_id=$3 FOR UPDATE",
    )
    .bind(id)
    .bind(org_id)
    .bind(project_id)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(CostError::NotFound)?;
    if row.owner_id != actor {
        return Err(CostError::NotOwner);
    }
    if approve && (row.requested_by == actor || worker_user_id == Some(actor)) {
        return Err(CostError::SelfApproval);
    }
    if row.status != "pending" {
        return Err(CostError::AlreadyDecided);
    }
    if approve && from_db(row.expires_at)? <= at {
        return Err(CostError::Expired);
    }
    if row.revision != expected_revision {
        return Err(CostError::RevisionConflict);
    }
    let status = if approve { "approved" } else { "dismissed" };
    if approve {
        let changed = sqlx::query(
            "UPDATE factory_cost_budgets SET limit_amount=limit_amount+$4, revision=revision+1, updated_at=clock_timestamp() \
             WHERE id=$1 AND org_id=$2 AND project_id=$3",
        )
        .bind(row.budget_id)
        .bind(org_id)
        .bind(project_id)
        .bind(row.amount)
        .execute(&mut **tx)
        .await?
        .rows_affected();
        if changed != 1 {
            return Err(CostError::NotFound);
        }
        sqlx::query(
            "UPDATE factory_pending_starts SET status='pending', attempts=GREATEST(0,attempts-1), \
             available_at=clock_timestamp(), lease_owner=NULL, lease_expires_at=NULL, \
             failure_code=NULL, last_error=NULL, updated_at=clock_timestamp() \
             WHERE id=$1 AND org_id=$2 AND factory_project_id=$3::text AND status='failed' \
               AND failure_code='manual_approval_required'",
        )
        .bind(row.pending_start_id)
        .bind(org_id)
        .bind(project_id)
        .execute(&mut **tx)
        .await?;
    }
    let updated = sqlx::query_as::<_, ApprovalRow>(
        "UPDATE factory_cost_approvals SET status=$5, decided_at=$6, decided_by=$4, revision=revision+1, updated_at=clock_timestamp() \
         WHERE id=$1 AND org_id=$2 AND project_id=$3 AND status='pending' \
         RETURNING id,budget_id,pending_start_id,work_item_id,requested_by,owner_id,amount,reason,status,revision,expires_at,decided_at,decided_by",
    )
    .bind(id)
    .bind(org_id)
    .bind(project_id)
    .bind(actor)
    .bind(status)
    .bind(to_db(at)?)
    .fetch_one(&mut **tx)
    .await?;
    updated.into_approval()
}

pub async fn reserve_attempt(
    tx: &mut Transaction<'_, Postgres>,
    org_id: &str,
    project_id: Uuid,
    pending_start_id: Uuid,
    work_item_generation: i64,
    attempt_ordinal: i64,
    work_item_id: &str,
    requested_by: &str,
    role: &str,
    tier: &str,
    amount_microusd: i64,
    at: Timestamp,
    approval_id: Uuid,
) -> Result<Option<BudgetRefusal>, CostError> {
    let rows = sqlx::query_as::<_, BudgetRow>(&format!(
        "SELECT {BUDGET_COLUMNS} FROM factory_cost_budgets \
         WHERE org_id=$1 AND project_id=$2 AND period_from<=$7 AND period_to>$7 \
           AND role IN ('*',$8) AND tier IN ('*',$9) ORDER BY id FOR UPDATE"
    ))
    .bind(org_id)
    .bind(project_id)
    .bind(to_db(at)?)
    .bind(role)
    .bind(tier)
    .fetch_all(&mut **tx)
    .await?;
    if rows.iter().any(|row| row.goal_id.is_some()) {
        return Err(CostError::EnforcementUnavailable);
    }
    let mut refusal = None;
    for row in rows {
        let budget = row.into_budget()?;
        if budget.unit == "microusd" && amount_microusd <= 0 {
            return Err(CostError::InvalidInput);
        }
        let amount = if budget.unit == "microusd" { amount_microusd } else { 1 };
        if budget.spent.unwrap_or_default() + budget.reserved + amount > budget.limit_amount {
            if refusal.is_none() {
                refusal = Some(BudgetRefusal {
                    budget_id: budget.id,
                    pending_start_id,
                    work_item_id: work_item_id.to_owned(),
                    requested_by: requested_by.to_owned(),
                    owner_id: sqlx::query_scalar("SELECT owner_id FROM factory_cost_budgets WHERE id=$1")
                        .bind(budget.id)
                        .fetch_one(&mut **tx)
                        .await?,
                    amount,
                    revision: budget.revision,
                });
            }
            continue;
        }
        sqlx::query(
            "UPDATE factory_cost_budgets SET reserved=reserved+$2, updated_at=clock_timestamp() WHERE id=$1",
        )
        .bind(budget.id)
        .bind(amount)
        .execute(&mut **tx)
        .await?;
        sqlx::query(
            "INSERT INTO factory_cost_budget_reservations \
             (budget_id,pending_start_id,work_item_generation,attempt_ordinal,org_id,project_id,work_item_id,amount) \
             VALUES ($1,$2,$3,$4,$5,$6,$7,$8)",
        )
        .bind(budget.id)
        .bind(pending_start_id)
        .bind(work_item_generation)
        .bind(attempt_ordinal)
        .bind(org_id)
        .bind(project_id)
        .bind(work_item_id)
        .bind(amount)
        .execute(&mut **tx)
        .await?;
    }
    if let Some(refusal) = refusal {
        for allocation in sqlx::query_as::<_, (Uuid, i64)>(
            "SELECT budget_id,amount FROM factory_cost_budget_reservations \
             WHERE pending_start_id=$1 AND work_item_generation=$2 AND attempt_ordinal=$3",
        )
        .bind(pending_start_id)
        .bind(work_item_generation)
        .bind(attempt_ordinal)
        .fetch_all(&mut **tx)
        .await?
        {
            release_allocation(tx, allocation.0, pending_start_id, work_item_generation, attempt_ordinal, allocation.1, 0).await?;
        }
        let input = ApprovalInput {
            id: approval_id,
            budget_id: refusal.budget_id,
            pending_start_id,
            work_item_id: refusal.work_item_id.clone(),
            requested_by: refusal.requested_by.clone(),
            owner_id: refusal.owner_id.clone(),
            amount: refusal.amount,
            reason: "Cost budget exhausted before dispatch".to_owned(),
            expires_at: Timestamp::from_second(at.as_second() + 7 * 24 * 60 * 60).map_err(|_| CostError::InvalidInput)?,
            revision: refusal.revision,
        };
        insert_approval(tx, org_id, project_id, &input).await?;
        return Ok(Some(refusal));
    }
    Ok(None)
}

pub async fn settle_ticket(
    tx: &mut Transaction<'_, Postgres>,
    ticket_id: Uuid,
    actual_microusd: i64,
    attempt_active: bool,
) -> Result<(), CostError> {
    let ticket = sqlx::query_as::<_, TicketIdentity>(
        "SELECT pending_start_id,work_item_generation,attempt_ordinal FROM factory_work_item_funding_tickets WHERE ticket_id=$1",
    )
    .bind(ticket_id)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(CostError::NotFound)?;
    let allocations = sqlx::query_as::<_, AllocationRow>(
        "SELECT r.budget_id,r.amount,b.unit FROM factory_cost_budget_reservations r \
         JOIN factory_cost_budgets b ON b.id=r.budget_id \
         WHERE r.pending_start_id=$1 AND r.work_item_generation=$2 AND r.attempt_ordinal=$3 ORDER BY r.budget_id FOR UPDATE",
    )
    .bind(ticket.pending_start_id)
    .bind(ticket.work_item_generation)
    .bind(ticket.attempt_ordinal)
    .fetch_all(&mut **tx)
    .await?;
    for allocation in allocations {
        if allocation.unit == "calls" {
            sqlx::query(
                "UPDATE factory_cost_budgets SET reserved=reserved-$2,spent=spent+$2,updated_at=clock_timestamp() WHERE id=$1",
            )
            .bind(allocation.budget_id)
            .bind(allocation.amount)
            .execute(&mut **tx)
            .await?;
            sqlx::query(
                "DELETE FROM factory_cost_budget_reservations WHERE budget_id=$1 AND pending_start_id=$2 \
                 AND work_item_generation=$3 AND attempt_ordinal=$4",
            )
            .bind(allocation.budget_id)
            .bind(ticket.pending_start_id)
            .bind(ticket.work_item_generation)
            .bind(ticket.attempt_ordinal)
            .execute(&mut **tx)
            .await?;
            continue;
        }
        let call_reservation: i64 = sqlx::query_scalar(
            "SELECT COALESCE(sum(t.reserved_microusd),0)::bigint FROM factory_work_item_funding_tickets t \
             WHERE t.pending_start_id=$1 AND t.work_item_generation=$2 AND t.attempt_ordinal=$3 \
               AND t.status IN ('held','unknown')",
        )
        .bind(ticket.pending_start_id)
        .bind(ticket.work_item_generation)
        .bind(ticket.attempt_ordinal)
        .fetch_one(&mut **tx)
        .await?;
        let new_reserved = call_reservation + if attempt_active { actual_microusd } else { 0 };
        let released = allocation.amount - new_reserved;
        release_allocation(
            tx,
            allocation.budget_id,
            ticket.pending_start_id,
            ticket.work_item_generation,
            ticket.attempt_ordinal,
            allocation.amount,
            released,
        )
        .await?;
        sqlx::query(
            "UPDATE factory_cost_budgets SET spent=spent+$2,updated_at=clock_timestamp() WHERE id=$1",
        )
        .bind(allocation.budget_id)
        .bind(actual_microusd)
        .execute(&mut **tx)
        .await?;
        sqlx::query(
            "UPDATE factory_cost_budget_reservations SET amount=$5 WHERE budget_id=$1 AND pending_start_id=$2 \
             AND work_item_generation=$3 AND attempt_ordinal=$4",
        )
        .bind(allocation.budget_id)
        .bind(ticket.pending_start_id)
        .bind(ticket.work_item_generation)
        .bind(ticket.attempt_ordinal)
        .bind(new_reserved)
        .execute(&mut **tx)
        .await?;
    }
    Ok(())
}

#[derive(sqlx::FromRow)]
struct TicketIdentity {
    pending_start_id: Uuid,
    work_item_generation: i64,
    attempt_ordinal: i64,
}

#[derive(sqlx::FromRow)]
struct AllocationRow {
    budget_id: Uuid,
    amount: i64,
    unit: String,
}

async fn release_allocation(
    tx: &mut Transaction<'_, Postgres>,
    budget_id: Uuid,
    pending_start_id: Uuid,
    generation: i64,
    ordinal: i64,
    amount: i64,
    spent: i64,
) -> Result<(), CostError> {
    sqlx::query(
        "UPDATE factory_cost_budgets SET reserved=reserved-$2,spent=spent+$3,updated_at=clock_timestamp() \
         WHERE id=$1 AND reserved>=$2",
    )
    .bind(budget_id)
    .bind(amount - spent)
    .bind(spent)
    .execute(&mut **tx)
    .await?;
    sqlx::query(
        "DELETE FROM factory_cost_budget_reservations WHERE budget_id=$1 AND pending_start_id=$2 \
         AND work_item_generation=$3 AND attempt_ordinal=$4",
    )
    .bind(budget_id)
    .bind(pending_start_id)
    .bind(generation)
    .bind(ordinal)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

pub async fn release_attempt(
    tx: &mut Transaction<'_, Postgres>,
    pending_start_id: Uuid,
    generation: i64,
    ordinal: i64,
    remaining_microusd: i64,
) -> Result<(), CostError> {
    let allocations = sqlx::query_as::<_, AllocationRow>(
        "SELECT r.budget_id,r.amount,b.unit FROM factory_cost_budget_reservations r \
         JOIN factory_cost_budgets b ON b.id=r.budget_id \
         WHERE r.pending_start_id=$1 AND r.work_item_generation=$2 AND r.attempt_ordinal=$3 ORDER BY r.budget_id FOR UPDATE",
    )
    .bind(pending_start_id)
    .bind(generation)
    .bind(ordinal)
    .fetch_all(&mut **tx)
    .await?;
    for allocation in allocations {
        let released = if allocation.unit == "calls" { 0 } else { remaining_microusd.min(allocation.amount) };
        if allocation.unit == "calls" {
            sqlx::query(
                "UPDATE factory_cost_budgets SET reserved=reserved-$2,spent=spent+$2,updated_at=clock_timestamp() WHERE id=$1",
            )
            .bind(allocation.budget_id)
            .bind(allocation.amount)
            .execute(&mut **tx)
            .await?;
        } else {
            sqlx::query(
                "UPDATE factory_cost_budgets SET reserved=reserved-$2,updated_at=clock_timestamp() WHERE id=$1 AND reserved>=$2",
            )
            .bind(allocation.budget_id)
            .bind(released)
            .execute(&mut **tx)
            .await?;
        }
        sqlx::query(
            "DELETE FROM factory_cost_budget_reservations WHERE budget_id=$1 AND pending_start_id=$2 \
             AND work_item_generation=$3 AND attempt_ordinal=$4",
        )
        .bind(allocation.budget_id)
        .bind(pending_start_id)
        .bind(generation)
        .bind(ordinal)
        .execute(&mut **tx)
        .await?;
    }
    Ok(())
}

pub async fn resolve_route(
    tx: &mut Transaction<'_, Postgres>,
    org_id: &str,
    project_id: Uuid,
    role: &str,
) -> Result<Option<(String, String, i64)>, CostError> {
    Ok(sqlx::query_as::<_, (String, String, i64)>(
        "SELECT provider,model,version FROM factory_project_routing WHERE org_id=$1 AND project_id=$2 AND role=$3",
    )
    .bind(org_id)
    .bind(project_id)
    .bind(role)
    .fetch_optional(&mut **tx)
    .await?)
}

pub async fn generate_recommendations(
    tx: &mut Transaction<'_, Postgres>,
    org_id: &str,
    project_id: Uuid,
    input: &RecommendationInput,
) -> Result<Vec<RoutingRecommendation>, CostError> {
    if input.role.is_empty() || input.reason.is_empty() {
        return Err(CostError::InvalidInput);
    }
    let evidence = sqlx::query_as::<_, EvidenceRow>(
        "SELECT e.model, count(*)::bigint AS samples, COALESCE(max(e.attempt),1)::bigint AS tries, \
         count(*) FILTER (WHERE e.failure_class IS NOT NULL OR e.outcome<>'complete')::bigint AS escalations, \
         COALESCE(sum(e.cost_usd),0)::float8 AS cost, \
         count(*) FILTER (WHERE e.outcome='complete')::bigint AS outcomes \
         FROM scarlett.event e WHERE e.org_id=$1 AND e.factory_project_id=$2::text \
           AND e.kind='run_end' AND e.role=$3 AND e.model IS NOT NULL AND e.cost_usd IS NOT NULL \
         GROUP BY e.model HAVING count(*)>=$4",
    )
    .bind(org_id)
    .bind(project_id)
    .bind(&input.role)
    .bind(MIN_RECOMMENDATION_SAMPLES)
    .fetch_all(&mut **tx)
    .await?;
    let mut result = Vec::new();
    for row in evidence {
        if row.outcomes == 0 || row.tries <= 1 && row.escalations == 0 {
            continue;
        }
        let Some((provider, model)) = row.model.split_once('/') else { continue };
        if provider == input.from_provider && model == input.from_model {
            continue;
        }
        let cost_per_outcome = (row.cost * 1_000_000.0 / row.outcomes as f64).round() as i64;
        let id = if result.is_empty() { input.id } else { Uuid::new_v4() };
        let recommendation = sqlx::query_as::<_, RecommendationRow>(
            "INSERT INTO factory_routing_recommendations \
             (id,org_id,project_id,owner_id,role,from_provider,from_model,to_provider,to_model,sample_count,tries,escalations,cost_per_outcome_micros,reason) \
             VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14) \
             ON CONFLICT DO NOTHING RETURNING id,role,from_provider,from_model,to_provider,to_model,sample_count,tries,escalations,cost_per_outcome_micros,status,revision,reason",
        )
        .bind(id)
        .bind(org_id)
        .bind(project_id)
        .bind(&input.owner_id)
        .bind(&input.role)
        .bind(provider)
        .bind(model)
        .bind(&input.to_provider)
        .bind(&input.to_model)
        .bind(row.samples)
        .bind(row.tries)
        .bind(row.escalations)
        .bind(cost_per_outcome)
        .bind(&input.reason)
        .fetch_optional(&mut **tx)
        .await?;
        if let Some(row) = recommendation {
            result.push(row.into_recommendation());
        }
    }
    Ok(result)
}

#[derive(sqlx::FromRow)]
struct EvidenceRow {
    model: String,
    samples: i64,
    tries: i64,
    escalations: i64,
    cost: f64,
    outcomes: i64,
}

#[derive(sqlx::FromRow)]
struct RecommendationRow {
    id: Uuid,
    role: String,
    from_provider: String,
    from_model: String,
    to_provider: String,
    to_model: String,
    sample_count: i64,
    tries: i64,
    escalations: i64,
    cost_per_outcome_micros: i64,
    status: String,
    revision: i64,
    reason: String,
}

impl RecommendationRow {
    fn into_recommendation(self) -> RoutingRecommendation {
        RoutingRecommendation {
            id: self.id,
            role: self.role,
            from_provider: self.from_provider,
            from_model: self.from_model,
            to_provider: self.to_provider,
            to_model: self.to_model,
            sample_count: self.sample_count,
            tries: self.tries,
            escalations: self.escalations,
            cost_per_outcome_micros: self.cost_per_outcome_micros,
            status: self.status,
            revision: self.revision,
            reason: self.reason,
        }
    }
}

pub async fn list_recommendations(
    tx: &mut Transaction<'_, Postgres>,
    org_id: &str,
    project_id: Uuid,
) -> Result<Vec<RoutingRecommendation>, CostError> {
    let rows = sqlx::query_as::<_, RecommendationRow>(
        "SELECT id,role,from_provider,from_model,to_provider,to_model,sample_count,tries,escalations,cost_per_outcome_micros,status,revision,reason \
         FROM factory_routing_recommendations WHERE org_id=$1 AND project_id=$2 ORDER BY created_at DESC,id",
    )
    .bind(org_id)
    .bind(project_id)
    .fetch_all(&mut **tx)
    .await?;
    Ok(rows.into_iter().map(RecommendationRow::into_recommendation).collect())
}

pub async fn decide_recommendation(
    tx: &mut Transaction<'_, Postgres>,
    org_id: &str,
    project_id: Uuid,
    id: Uuid,
    actor: &str,
    approve: bool,
    expected_revision: i64,
    eligible: bool,
) -> Result<RoutingRecommendation, CostError> {
    let row = sqlx::query_as::<_, RecommendationOwner>(
        "SELECT owner_id,role,to_provider,to_model,status,revision FROM factory_routing_recommendations \
         WHERE id=$1 AND org_id=$2 AND project_id=$3 FOR UPDATE",
    )
    .bind(id)
    .bind(org_id)
    .bind(project_id)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(CostError::NotFound)?;
    if row.owner_id != actor {
        return Err(CostError::NotOwner);
    }
    if row.status != "pending" {
        return Err(CostError::AlreadyDecided);
    }
    if row.revision != expected_revision {
        return Err(CostError::RevisionConflict);
    }
    if approve && !eligible {
        return Err(CostError::IneligibleModel);
    }
    if approve {
        let version: i64 = sqlx::query_scalar(
            "SELECT COALESCE(max(version),0)+1 FROM factory_project_routing WHERE org_id=$1 AND project_id=$2",
        )
        .bind(org_id)
        .bind(project_id)
        .fetch_one(&mut **tx)
        .await?;
        sqlx::query(
            "INSERT INTO factory_project_routing (org_id,project_id,role,provider,model,version,recommendation_id) \
             VALUES ($1,$2,$3,$4,$5,$6,$7) ON CONFLICT (org_id,project_id,role) DO UPDATE SET \
             provider=EXCLUDED.provider,model=EXCLUDED.model,version=EXCLUDED.version,recommendation_id=EXCLUDED.recommendation_id,updated_at=clock_timestamp()",
        )
        .bind(org_id)
        .bind(project_id)
        .bind(&row.role)
        .bind(&row.to_provider)
        .bind(&row.to_model)
        .bind(version)
        .bind(id)
        .execute(&mut **tx)
        .await?;
    }
    let status = if approve { "approved" } else { "dismissed" };
    let updated = sqlx::query_as::<_, RecommendationRow>(
        "UPDATE factory_routing_recommendations SET status=$5,revision=revision+1,updated_at=clock_timestamp() \
         WHERE id=$1 AND org_id=$2 AND project_id=$3 AND status='pending' \
         RETURNING id,role,from_provider,from_model,to_provider,to_model,sample_count,tries,escalations,cost_per_outcome_micros,status,revision,reason",
    )
    .bind(id)
    .bind(org_id)
    .bind(project_id)
    .bind(actor)
    .bind(status)
    .fetch_one(&mut **tx)
    .await?;
    Ok(updated.into_recommendation())
}

#[derive(sqlx::FromRow)]
struct RecommendationOwner {
    owner_id: String,
    role: String,
    to_provider: String,
    to_model: String,
    status: String,
    revision: i64,
}
