use chrono::{DateTime, Utc};
use scarlett_core::daily::BudgetSignal;
use sqlx::PgPool;

use crate::pg::cost_control::{CostError,list_budgets};

pub(super) async fn report(pool: &PgPool, org: &str, project: &str, from: DateTime<Utc>, now: DateTime<Utc>) -> Result<Vec<BudgetSignal>, CostError> {
    let Ok(project) = uuid::Uuid::parse_str(project) else { return Ok(Vec::new()); };
    let at = jiff::Timestamp::from_millisecond(now.timestamp_millis()).map_err(|_| CostError::InvalidInput)?;
    let mut tx = pool.begin().await?;
    let rows = list_budgets(&mut tx, org, project, at).await?;
    let mut signals = Vec::with_capacity(rows.len());
    for row in rows {
        let change = if row.spent.is_some() {
            let start = DateTime::<Utc>::from_timestamp_millis(row.period_from.as_millisecond()).ok_or(CostError::InvalidInput)?;
            sqlx::query_scalar(
                "SELECT coalesce(sum(CASE WHEN $6 THEN actual ELSE 1 END),0)::bigint FROM (
                    SELECT actual FROM public.factory_cost_calls WHERE budget_id=$1 AND org_id=$2 AND project_id=$3
                      AND requested_at >= $4 AND requested_at < $7 AND state='settled' AND settled_at >= $5 AND settled_at < $7
                    UNION ALL
                    SELECT actual FROM public.factory_agent_calls WHERE budget_id=$1 AND org_id=$2 AND project_id=$3
                      AND requested_at >= $4 AND requested_at < $7 AND state='settled' AND settled_at >= $5 AND settled_at < $7
                 ) charges",
            ).bind(row.id).bind(org).bind(project).bind(start).bind(from).bind(row.unit == "microUsd").bind(now)
                .fetch_one(&mut *tx).await?
        } else { None };
        signals.push(BudgetSignal { id: row.id.to_string(), goal: row.goal_id, tier: row.tier, unit: row.unit,
            period: row.period, limit: row.limit_amount, spent: row.spent, reserved: row.reserved, state: row.state, change });
    }
    tx.commit().await?;
    Ok(signals)
}
