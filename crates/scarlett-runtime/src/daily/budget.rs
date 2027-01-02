use chrono::{DateTime, Datelike, NaiveDate, Utc};
use scarlett_core::daily::reviews::MonthlyBudget;
use sqlx::PgPool;
use uuid::Uuid;

const MONTHLY: &str = "SELECT b.id::text,b.goal_id,b.tier,b.unit,
    (SELECT h.limit_amount FROM public.factory_cost_budget_history h
      WHERE h.org_id=b.org_id AND h.project_id=b.project_id AND h.budget_id=b.id
        AND h.recorded_at < $4 ORDER BY h.recorded_at DESC,h.revision DESC LIMIT 1),
    CASE WHEN b.unit IN ('microUsd','calls') AND coalesce(usage.complete,true)
         THEN coalesce(usage.amount,0)::bigint END
  FROM public.factory_cost_budgets b
  CROSS JOIN LATERAL (
    SELECT bool_and(
        (call.state='released' AND call.actual_at < $5) OR
        (call.state='settled' AND call.settled_at IS NOT NULL AND call.settled_at < $5
         AND (b.unit='calls' OR call.actual IS NOT NULL))
      ) AS complete,
      sum(CASE WHEN call.state='settled' THEN CASE WHEN b.unit='calls' THEN 1 ELSE call.actual END END) AS amount
    FROM (
      SELECT c.state,c.actual,c.actual_at,c.settled_at FROM public.factory_cost_calls c
      WHERE c.budget_id=b.id AND c.org_id=b.org_id AND c.project_id=b.project_id
        AND c.requested_at >= $3 AND c.requested_at < $4
      UNION ALL
      SELECT c.state,c.actual,c.actual_at,c.settled_at FROM public.factory_agent_calls c
      WHERE c.budget_id=b.id AND c.org_id=b.org_id AND c.project_id=b.project_id
        AND c.requested_at >= $3 AND c.requested_at < $4
    ) call
  ) usage
 WHERE b.org_id=$1 AND b.project_id=$2 AND b.period='monthly' AND b.created_at < $4
 ORDER BY b.id LIMIT 100";

pub(super) async fn report(
    pool: &PgPool,
    org: &str,
    project: &str,
    date: NaiveDate,
    cutoff: DateTime<Utc>,
) -> Result<Vec<MonthlyBudget>, sqlx::Error> {
    let Ok(project) = Uuid::parse_str(project) else { return Ok(Vec::new()) };
    let Some(end) = date.with_day(1) else { return Ok(Vec::new()) };
    let Some(start) = end.pred_opt().and_then(|day| day.with_day(1)) else { return Ok(Vec::new()) };
    let from = start.and_time(chrono::NaiveTime::MIN).and_utc();
    let to = end.and_time(chrono::NaiveTime::MIN).and_utc();
    let rows: Vec<(String, Option<String>, String, String, Option<i64>, Option<i64>)> =
        sqlx::query_as(MONTHLY).bind(org).bind(project).bind(from).bind(to).bind(cutoff)
            .fetch_all(pool).await?;
    Ok(rows.into_iter().map(|(id, goal_id, tier, unit, plan, actual)| MonthlyBudget {
        id, goal_id, tier, unit, from, to, plan, actual,
    }).collect())
}
