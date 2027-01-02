use jiff::Timestamp;
use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;

use super::cost_control::{
    CostError, MatchingBudget, Unit, installed, usage, to_db, valid_text,
};
use super::{cost_agent_approval, work_item_funding::FundingError};

#[derive(Clone, Copy, Debug)]
pub struct AgentCallCostContext<'a> {
    pub org_id: &'a str,
    pub project_id: Uuid,
    pub agent_id: &'a str,
    pub run_id: &'a str,
    pub tier: &'a str,
    pub provider: &'a str,
    pub model: &'a str,
    pub at: Timestamp,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CallCost {
    Unknown,
    AtMost(i64),
}

#[derive(Clone, Copy, Debug)]
pub struct AgentCallReservation {
    pub call_id: Uuid,
    pub cap_microusd: Option<i64>,
}

#[derive(Clone, Copy, Debug)]
pub enum AgentCallAuthorization {
    PassThrough(AgentCallReservation),
    Reserved(AgentCallReservation),
}



async fn begin_agent_call_in(
    tx: &mut Transaction<'_, Postgres>,
    context: AgentCallCostContext<'_>,
    cost: CallCost,
    call_id: Uuid,
) -> Result<AgentCallAuthorization, FundingError> {
    let recorded: bool = sqlx::query_scalar("SELECT to_regclass('factory_agent_calls') IS NOT NULL")
        .fetch_one(&mut **tx).await?;
    if !recorded {
        return Err(FundingError::CostEnforcementUnavailable);
    }
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1::uuid::text, 0))")
        .bind(call_id).execute(&mut **tx).await?;
    let replay: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM factory_agent_calls WHERE call_id=$1)")
        .bind(call_id).fetch_one(&mut **tx).await?;
    if replay {
        return Err(FundingError::CallAlreadyReserved { ticket_id: call_id.to_string() });
    }
    if !installed(tx).await? {
        return Err(FundingError::CostEnforcementUnavailable);
    }
    let goal = cost_agent_approval::scope(tx, context).await?;
    let owner = super::cost_approvals::lock_project(tx, context.org_id, context.project_id).await?;
    let budgets = super::cost_nodes::matching(tx,context.org_id,context.project_id,context.tier,
        goal.as_ref().and_then(|s| s.goal.as_deref()),goal.as_ref().map(|s| s.item.as_str()),context.at).await?;
    let cap = match cost {
        CallCost::AtMost(amount) if amount > 0 => Some(amount),
        CallCost::AtMost(_) => return Err(FundingError::InvalidAmount),
        CallCost::Unknown => None,
    };
    let approvals = check_agent_budgets(tx, context, &budgets, cap, call_id, goal.as_ref().map(|scope| (scope,owner.as_str()))).await?;
    if budgets.is_empty() {
        record_agent_call(tx, context, goal.as_ref(), call_id, None, None).await?;
        return Ok(AgentCallAuthorization::PassThrough(AgentCallReservation { call_id, cap_microusd: None }));
    }
    for budget in budgets {
        record_agent_call(tx, context, goal.as_ref(), call_id, Some(budget.id), Some(budget_amount(budget.unit, cap)?)).await?;
    }
    cost_agent_approval::consume(tx, context, call_id, &approvals).await?;
    Ok(AgentCallAuthorization::Reserved(AgentCallReservation { call_id, cap_microusd: cap }))
}

fn budget_amount(unit: Unit, cap: Option<i64>) -> Result<i64, FundingError> {
    if unit == Unit::Money { cap.ok_or(FundingError::CostEnforcementUnavailable) } else { Ok(1) }
}

async fn check_agent_budgets(
    tx: &mut Transaction<'_, Postgres>,
    context: AgentCallCostContext<'_>,
    budgets: &[MatchingBudget],
    cap: Option<i64>,
    call_id: Uuid,
    scope: Option<(&cost_agent_approval::Scope, &str)>,
) -> Result<Vec<Uuid>, FundingError> {
    if cap.is_none() && budgets.iter().any(|budget| budget.unit == Unit::Money) {
        return Err(FundingError::CostEnforcementUnavailable);
    }
    let mut approvals = Vec::new();
    if let Some((goal, _)) = scope {
        cost_agent_approval::require_unblocked(tx, context, call_id, goal).await?;
    }
    for budget in budgets {
        let current = usage(tx, *budget).await?;
        if current.unknown > 0 {
            return Err(FundingError::CostEnforcementUnavailable);
        }
        let amount = budget_amount(budget.unit, cap)?;
        let spent = current.spent.saturating_add(current.reserved);
        let required = spent.checked_add(amount).ok_or(FundingError::InvalidAmount)?;
        if let Some((goal, owner)) = scope {
            if let Some(id) = cost_agent_approval::check(tx, context, call_id, goal, owner, *budget, spent, required, amount).await? {
                approvals.push(id);
                continue;
            }
        }
        if required > budget.limit {
            return Err(FundingError::CostControl(CostError::LimitExceeded));
        }
    }
    Ok(approvals)
}

async fn record_agent_call(
    tx: &mut Transaction<'_, Postgres>,
    context: AgentCallCostContext<'_>,
    scope: Option<&cost_agent_approval::Scope>,
    call_id: Uuid,
    budget: Option<Uuid>,
    amount: Option<i64>,
) -> Result<(), FundingError> {
    sqlx::query(
        "INSERT INTO factory_agent_calls
         (id,call_id,budget_id,org_id,project_id,agent_id,run_id,role,tier,provider,model,requested_at,cap,state,work_item_id,goal_id)
         VALUES ($1,$2,$3,$4,$5,$6,$7,'agent',$8,$9,$10,$11,$12,'reserved',$13,$14)",
    )
    .bind(Uuid::new_v4()).bind(call_id).bind(budget).bind(context.org_id).bind(context.project_id)
    .bind(context.agent_id).bind(context.run_id).bind(context.tier).bind(context.provider).bind(context.model)
     .bind(to_db(context.at)?).bind(amount)
    .bind(scope.map(|s| s.item.as_str())).bind(scope.and_then(|s| s.goal.as_deref())).execute(&mut **tx).await?;
    Ok(())
}

pub async fn settle_agent_call(
    pool: &PgPool,
    call_id: Uuid,
    actual_microusd: Option<i64>,
    at: Timestamp,
) -> Result<(), FundingError> {
    if call_id.is_nil() {
        return Err(FundingError::InvalidIdentity);
    }
    if actual_microusd.is_some_and(|actual| actual < 0) {
        return Err(FundingError::InvalidAmount);
    }
    let mut tx = pool.begin().await?;
    let result = settle_agent_call_in(&mut tx, call_id, actual_microusd, at).await;
    match result {
        Ok(()) => {
            tx.commit().await?;
            Ok(())
        }
        Err(error) => {
            tx.rollback().await?;
            Err(error)
        }
    }
}

async fn settle_agent_call_in(
    tx: &mut Transaction<'_, Postgres>,
    call_id: Uuid,
    actual_microusd: Option<i64>,
    at: Timestamp,
) -> Result<(), FundingError> {
    let rows = sqlx::query_as::<_, (Uuid, Option<String>, String, Option<i64>)>(
        "SELECT c.id,b.unit,c.state,c.actual FROM factory_agent_calls c \
         LEFT JOIN factory_cost_budgets b ON b.id=c.budget_id \
         WHERE c.call_id=$1 ORDER BY c.id FOR UPDATE OF c",
    )
    .bind(call_id)
    .fetch_all(&mut **tx)
    .await?;
    if rows.is_empty() {
        return Err(FundingError::MissingTicket);
    }
    let at = to_db(at)?;
    for (id, unit, state, actual) in &rows {
        let value = if unit.as_deref() == Some("calls") {
            Some(1)
        } else {
            actual_microusd
        };
        match state.as_str() {
            "settled" if *actual == value => {}
            "expired" if value.is_none() => {}
            "reserved" | "expired" => {
                let (next, next_actual) = match value {
                    Some(actual) => ("settled", Some(actual)),
                    None => ("expired", None),
                };
                let changed = sqlx::query(
                    "UPDATE factory_agent_calls SET state=$2,actual=$3,actual_at=$4,price_microusd=$5, \
                     settled_at=CASE WHEN $2='settled' THEN $4 ELSE NULL END \
                     WHERE id=$1 AND state IN ('reserved','expired')",
                )
                .bind(id)
                .bind(next)
                .bind(next_actual)
                .bind(at).bind(actual_microusd)
                .execute(&mut **tx)
                .await?
                .rows_affected();
                if changed != 1 {
                    return Err(FundingError::SettlementConflict);
                }
            }
            _ => return Err(FundingError::SettlementConflict),
        }
    }
    Ok(())
}

pub fn valid_run_id(run_id: &str) -> bool {
    valid_text(run_id, 256)
}

impl AgentCallCostContext<'_> {
    pub(crate) fn validate(&self) -> Result<(), FundingError> {
        if self.project_id.is_nil()
            || !valid_text(self.org_id, 256)
            || !valid_text(self.agent_id, 256)
            || !valid_run_id(self.run_id)
            || !matches!(self.tier, "cheap" | "mid" | "smart")
            || !valid_text(self.provider, 256)
            || !valid_text(self.model, 256)
        {
            return Err(FundingError::InvalidIdentity);
        }
        Ok(())
    }
}

pub fn reservation_cost(model: &str, estimated_input_tokens: u64, max_output_tokens: Option<u32>) -> CallCost {
    let Some(spec) = crate::agents::model_catalog::resolve_rig_model_spec(model) else {
        return CallCost::Unknown;
    };
    let Some(pricing) = spec.pricing.as_ref() else {
        return CallCost::Unknown;
    };
    let output = u64::from(
        max_output_tokens
            .or_else(|| spec.output_limit())
            .unwrap_or(0),
    );
    if output == 0 {
        return CallCost::Unknown;
    }
    let input_price = pricing
        .input
        .max(pricing.cache_read.unwrap_or(0.0))
        .max(pricing.cache_write.unwrap_or(0.0));
    if !input_price.is_finite()
        || !pricing.output.is_finite()
        || input_price < 0.0
        || pricing.output < 0.0
    {
        return CallCost::Unknown;
    }
    let charge = |tokens: u64, usd_per_million: f64| -> Option<i64> {
        let micros = (tokens as f64) * usd_per_million;
        if !micros.is_finite() || micros < 0.0 || micros > i64::MAX as f64 {
            return None;
        }
        Some(micros.ceil() as i64)
    };
    match (
        charge(estimated_input_tokens, input_price),
        charge(output, pricing.output),
    ) {
        (Some(input), Some(output)) => CallCost::AtMost(
            input.saturating_add(output),
        ),
        _ => CallCost::Unknown,
    }
}

pub fn actual_cost(
    model: &str,
    tokens: &crate::providers::BillableTokens,
) -> Option<i64> {
    let pricing = crate::agents::model_catalog::resolve_rig_model_spec(model)?.pricing.as_ref()?;
    if tokens.inconsistent_total {
        return None;
    }
    let charge = |tokens: Option<u64>, usd_per_million: Option<f64>| -> Option<i64> {
        let tokens = tokens?;
        if tokens == 0 {
            return Some(0);
        }
        let price = usd_per_million?;
        if !price.is_finite() || price < 0.0 {
            return None;
        }
        let micros = (tokens as f64) * price;
        if !micros.is_finite() || micros > i64::MAX as f64 {
            return None;
        }
        Some(micros.ceil() as i64)
    };
    let input_price = if tokens.cached_share_unknown {
        pricing.input.max(pricing.cache_read.unwrap_or(0.0))
    } else {
        pricing.input
    };
    let uncached = charge(tokens.uncached_input, Some(input_price))?;
    let output = charge(tokens.output, Some(pricing.output))?;
    let cached = if tokens.cached_share_unknown {
        0
    } else {
        charge(tokens.cached_input_read, pricing.cache_read)?
    };
    let written = charge(tokens.cache_write, pricing.cache_write)?;
    Some(uncached.saturating_add(output).saturating_add(cached).saturating_add(written))
}

pub(crate) async fn begin_positioned_agent_call(
    pool: &PgPool,
    context: AgentCallCostContext<'_>,
    cost: CallCost,
    position: Uuid,
    digest: &[u8; 32],
) -> Result<AgentCallAuthorization, FundingError> {
    context.validate()?;
    let mut tx = pool.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1::uuid::text, 1))")
        .bind(position).execute(&mut *tx).await?;
    if has_legacy_call(&mut tx, context).await? {
        return Err(FundingError::CallAlreadyReserved { ticket_id: position.to_string() });
    }
    let call_id = positioned_attempt(&mut tx, position, digest).await?;
    let result = begin_agent_call_in(&mut tx, context, cost, call_id).await;
    match result {
        Ok(_) | Err(FundingError::AgentGoalApprovalRequired { .. }) => tx.commit().await?,
        Err(_) => tx.rollback().await?,
    }
    result
}

async fn has_legacy_call(
    tx: &mut Transaction<'_, Postgres>,
    context: AgentCallCostContext<'_>,
) -> Result<bool, FundingError> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM factory_agent_calls c
         WHERE c.org_id=$1 AND c.project_id=$2 AND c.run_id=$3 AND c.agent_id=$4
           AND c.provider=$5 AND c.model=$6 AND NOT EXISTS
             (SELECT 1 FROM factory_agent_call_attempts a WHERE a.call_id=c.call_id))",
    ).bind(context.org_id).bind(context.project_id).bind(context.run_id).bind(context.agent_id)
        .bind(context.provider).bind(context.model).fetch_one(&mut **tx).await?)
}

async fn positioned_attempt(
    tx: &mut Transaction<'_, Postgres>,
    position: Uuid,
    digest: &[u8; 32],
) -> Result<Uuid, FundingError> {
    let row: Option<(i16, Uuid, Vec<u8>, bool)> = sqlx::query_as(
        "SELECT attempt, call_id, wire_digest, rejected_at IS NOT NULL
         FROM factory_agent_call_attempts WHERE position_id=$1
         ORDER BY attempt DESC LIMIT 1 FOR UPDATE",
    ).bind(position).fetch_optional(&mut **tx).await?;
    let attempt = match row {
        Some((_, _, saved, _)) if saved.as_slice() != digest => return Err(FundingError::TicketConflict),
        Some((_, call_id, _, false)) => return Ok(call_id),
        Some((attempt, call_id, _, true)) => attempt.checked_add(1).filter(|value| *value <= 10)
            .ok_or_else(|| FundingError::CallAlreadyReserved { ticket_id: call_id.to_string() })?,
        None => 0,
    };
    let call_id = Uuid::new_v4();
    sqlx::query("INSERT INTO factory_agent_call_attempts (position_id,attempt,call_id,wire_digest)
                 VALUES ($1,$2,$3,$4)")
        .bind(position).bind(attempt).bind(call_id).bind(digest.as_slice())
        .execute(&mut **tx).await?;
    Ok(call_id)
}

pub(crate) async fn record_agent_rate_limit(
    pool: &PgPool,
    call_id: Uuid,
) -> Result<(), FundingError> {
    let mut tx = pool.begin().await?;
    settle_agent_call_in(&mut tx, call_id, Some(0), Timestamp::now()).await?;
    let updated = sqlx::query("UPDATE factory_agent_call_attempts SET rejected_at=now()
                               WHERE call_id=$1 AND rejected_at IS NULL")
        .bind(call_id).execute(&mut *tx).await?.rows_affected();
    if updated != 1 {
        return Err(FundingError::SettlementConflict);
    }
    tx.commit().await?;
    Ok(())
}

pub async fn begin_agent_call(
    pool: &PgPool,
    context: AgentCallCostContext<'_>,
    cost: CallCost,
    max_microusd: Option<i64>,
) -> Result<AgentCallAuthorization, FundingError> {
    begin_identified_agent_call(pool, context, cost, max_microusd, Uuid::new_v4()).await
}

pub async fn begin_identified_agent_call(
    pool: &PgPool,
    context: AgentCallCostContext<'_>,
    cost: CallCost,
    max_microusd: Option<i64>,
    call_id: Uuid,
) -> Result<AgentCallAuthorization, FundingError> {
    context.validate()?;
    if max_microusd.is_some_and(|cap| cap <= 0) {
        return Err(FundingError::InvalidAmount);
    }
    if let CallCost::AtMost(required) = cost {
        if let Some(cap) = max_microusd {
            if required > cap {
                return Err(FundingError::InsufficientFunds {
                    available_microusd: cap,
                    requested_microusd: required,
                });
            }
        }
    }
    let mut tx = pool.begin().await?;
    let result = begin_agent_call_in(&mut tx, context, cost, call_id).await;
    match result {
        Err(error @ FundingError::AgentGoalApprovalRequired { .. }) => {
            tx.commit().await?;
            Err(error)
        }
        Ok(result) => {
            tx.commit().await?;
            Ok(result)
        }
        Err(error) => {
            tx.rollback().await?;
            Err(error)
        }
    }
}
