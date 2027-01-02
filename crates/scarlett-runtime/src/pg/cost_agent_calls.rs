use jiff::Timestamp;
use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;

use super::cost_control::{
    CostError, MatchingBudget, Unit, Usage, installed, period_bounds, to_db, valid_text,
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

async fn matching_budgets(
    tx: &mut Transaction<'_, Postgres>,
    context: AgentCallCostContext<'_>,
) -> Result<Vec<MatchingBudget>, CostError> {
    let missing_scope: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM factory_cost_budgets WHERE org_id=$1 AND project_id=$2 AND tier=$3 AND goal_id IS NOT NULL) AND NOT EXISTS (SELECT 1 FROM factory_open_runs r JOIN factory_board_items b ON b.org_id=r.org_id AND b.factory_project_id=r.factory_project_id AND b.work_item_id=r.work_item_id WHERE r.org_id=$1 AND r.factory_project_id=$2::text AND r.kickoff_id=$4 AND NULLIF(b.metadata->>'objectiveId','') IS NOT NULL)")
        .bind(context.org_id).bind(context.project_id).bind(context.tier).bind(context.run_id)
        .fetch_one(&mut **tx).await?;
    if missing_scope { return Err(CostError::EnforcementUnavailable); }
    let rows = sqlx::query_as::<_, (Uuid, String, String, i64)>(
        "SELECT id,unit,period,limit_amount FROM factory_cost_budgets \
         WHERE org_id=$1 AND project_id=$2 AND tier=$3 AND (goal_id IS NULL OR goal_id IN \
           (SELECT b.metadata->>'objectiveId' FROM factory_open_runs r JOIN factory_board_items b ON b.org_id=r.org_id AND b.factory_project_id=r.factory_project_id AND b.work_item_id=r.work_item_id \
            WHERE r.org_id=$1 AND r.factory_project_id=$2::text AND r.kickoff_id=$4)) ORDER BY id FOR UPDATE",
    )
    .bind(context.org_id)
    .bind(context.project_id)
    .bind(context.tier)
    .bind(context.run_id)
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

async fn agent_usage(
    tx: &mut Transaction<'_, Postgres>,
    budget: MatchingBudget,
) -> Result<Usage, CostError> {
    let row = sqlx::query_as::<_, (i64, i64, i64)>(
        "WITH provider_calls AS ( \
           SELECT COALESCE(sum(actual) FILTER (WHERE state='settled' AND $4),0)::bigint + \
                  count(*) FILTER (WHERE state='settled' AND NOT $4)::bigint AS spent, \
                  COALESCE(sum(cap) FILTER (WHERE state IN ('reserved','expired')),0)::bigint AS reserved, \
                  count(*) FILTER (WHERE state='expired')::bigint AS unknown \
           FROM factory_cost_calls WHERE budget_id=$1 AND requested_at>=$2 AND requested_at<$3 \
         ), agent_calls AS ( \
           SELECT COALESCE(sum(actual) FILTER (WHERE state='settled' AND $4),0)::bigint + \
                  count(*) FILTER (WHERE state='settled' AND NOT $4)::bigint AS spent, \
                  COALESCE(sum(cap) FILTER (WHERE state IN ('reserved','expired')),0)::bigint AS reserved, \
                  count(*) FILTER (WHERE state='expired')::bigint AS unknown \
           FROM factory_agent_calls WHERE budget_id=$1 AND requested_at>=$2 AND requested_at<$3 \
         ), grant_usage AS ( \
           SELECT COALESCE(sum(remaining),0)::bigint AS reserved FROM factory_cost_attempt_grants \
           WHERE budget_id=$1 AND period_from=$2 AND period_to=$3 AND $4 \
         ) \
         SELECT provider_calls.spent + agent_calls.spent, \
                provider_calls.reserved + agent_calls.reserved + grant_usage.reserved, \
                provider_calls.unknown + agent_calls.unknown \
         FROM provider_calls CROSS JOIN agent_calls CROSS JOIN grant_usage",
    )
    .bind(budget.id)
    .bind(to_db(budget.period_from)?)
    .bind(to_db(budget.period_to)?)
    .bind(budget.unit == Unit::Money)
    .fetch_one(&mut **tx)
    .await?;
    Ok(Usage { spent: row.0, reserved: row.1, unknown: row.2 })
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
    let scoped = installed(tx).await?;
    let goal = if scoped { cost_agent_approval::scope(tx, context).await? } else { None };
    let owner = if goal.is_some() {
        Some(super::cost_approvals::lock_project(tx, context.org_id, context.project_id).await?)
    } else {
        None
    };
    let budgets = if scoped { matching_budgets(tx, context).await? } else { Vec::new() };
    let cap = match cost {
        CallCost::AtMost(amount) if amount > 0 => Some(amount),
        CallCost::AtMost(_) => return Err(FundingError::InvalidAmount),
        CallCost::Unknown => None,
    };
    let approvals = check_agent_budgets(tx, context, &budgets, cap, call_id, goal.as_ref().zip(owner.as_deref())).await?;
    if budgets.is_empty() {
        record_agent_call(tx, context, call_id, None, None).await?;
        return Ok(AgentCallAuthorization::PassThrough(AgentCallReservation { call_id, cap_microusd: None }));
    }
    for budget in budgets {
        record_agent_call(tx, context, call_id, Some(budget.id), Some(budget_amount(budget.unit, cap)?)).await?;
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
    for budget in budgets {
        let current = agent_usage(tx, *budget).await?;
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
    call_id: Uuid,
    budget: Option<Uuid>,
    amount: Option<i64>,
) -> Result<(), FundingError> {
    sqlx::query(
        "INSERT INTO factory_agent_calls
         (id,call_id,budget_id,org_id,project_id,agent_id,run_id,role,tier,provider,model,requested_at,cap,state)
         VALUES ($1,$2,$3,$4,$5,$6,$7,'agent',$8,$9,$10,$11,$12,'reserved')",
    )
    .bind(Uuid::new_v4()).bind(call_id).bind(budget).bind(context.org_id).bind(context.project_id)
    .bind(context.agent_id).bind(context.run_id).bind(context.tier).bind(context.provider).bind(context.model)
    .bind(to_db(context.at)?).bind(amount).execute(&mut **tx).await?;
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
                    "UPDATE factory_agent_calls SET state=$2,actual=$3,actual_at=$4, \
                     settled_at=CASE WHEN $2='settled' THEN $4 ELSE NULL END \
                     WHERE id=$1 AND state IN ('reserved','expired')",
                )
                .bind(id)
                .bind(next)
                .bind(next_actual)
                .bind(at)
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

impl AgentCallCostContext<'_> {
    pub(crate) fn validate(&self) -> Result<(), FundingError> {
        if self.project_id.is_nil()
            || !valid_text(self.org_id, 256)
            || !valid_text(self.agent_id, 256)
            || !valid_text(self.run_id, 256)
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

pub async fn begin_agent_call(
    pool: &PgPool,
    context: AgentCallCostContext<'_>,
    cost: CallCost,
    max_microusd: Option<i64>,
) -> Result<AgentCallAuthorization, FundingError> {
    begin_identified_agent_call(pool, context, cost, max_microusd, Uuid::new_v4()).await
}

pub(crate) async fn begin_identified_agent_call(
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
