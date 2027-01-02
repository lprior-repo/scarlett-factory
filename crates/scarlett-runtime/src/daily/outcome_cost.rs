use chrono::{DateTime, Datelike, NaiveDate, TimeZone, Utc};
use scarlett_core::daily::{Measure, due, reviews::MonthlyOutcomeCost};
use sqlx::PgPool;

const TREND: &str = "WITH integrations AS (
    SELECT DISTINCT ON (i.run_id,i.commit_sha,i.objective_id,i.key_result_id)
        i.run_id,i.commit_sha,i.objective_id,i.key_result_id,i.work_item_id,
        i.cost_pending_start_id,i.integrated_at
    FROM public.factory_trial_goal_integrations i
    WHERE i.org_id=$1 AND i.project_id=$2 AND i.integrated_at >= $3 AND i.integrated_at < $5
    ORDER BY i.run_id,i.commit_sha,i.objective_id,i.key_result_id,i.integrated_at,i.trial_id
), measured AS (
    SELECT i.objective_id,i.key_result_id,i.integrated_at >= $4 AS current,
        sign(s.expected_delta)::numeric * (s.value::numeric - b.value::numeric) AS movement,
        charge.usd
    FROM integrations i
    LEFT JOIN public.factory_goal_outcome_samples s ON s.org_id=$1 AND s.project_id=$2
        AND s.objective_id=i.objective_id AND s.key_result_id=i.key_result_id
        AND s.work_item_id=i.work_item_id AND s.commit_id=i.commit_sha AND s.sampled_at < $6
    LEFT JOIN public.factory_goal_outcome_samples b ON b.org_id=s.org_id AND b.project_id=s.project_id
        AND b.objective_id=s.objective_id AND b.key_result_id=s.key_result_id
        AND b.work_item_id=s.work_item_id AND b.commit_id=s.baseline_commit_id AND b.sampled_at < $6
    CROSS JOIN LATERAL (
        SELECT CASE WHEN count(*) > 0 AND bool_and(t.status='settled' AND t.updated_at < $6
                     AND (r.ticket_id IS NULL OR r.created_at < $6))
                    THEN sum(coalesce(r.true_microusd,t.actual_microusd)) / 1000000.0 END AS usd
        FROM public.factory_work_item_funding_tickets t
        LEFT JOIN public.factory_work_item_funding_reconciliations r ON t.ticket_id=r.ticket_id
        WHERE t.org_id=$1 AND t.factory_project_id=$2 AND t.work_item_id=i.work_item_id
            AND t.pending_start_id=i.cost_pending_start_id
    ) charge
    UNION ALL
    SELECT c.objective_id,c.key_result_id,l.landed_at >= $4 AS current,
        CASE WHEN c.status IN ('passed','failed') AND c.settled_at < $6
             AND c.result->'comparisonRecorded'='true'::jsonb
             THEN sign(c.expected_delta)::numeric * c.outcome_change::numeric END AS movement,
        CASE WHEN l.costs_complete THEN l.cost_usd END AS usd
    FROM public.factory_work_item_landings l
    JOIN public.scarlett_post_merge_checks c ON c.org_id=l.org_id AND c.project_id=l.factory_project_id
        AND c.run_id=l.run_id AND c.work_item_id=l.work_item_id AND c.merge_commit_sha=l.merge_commit_sha
    WHERE l.org_id=$1 AND l.factory_project_id=$2 AND l.landed_at >= $3 AND l.landed_at < $5
        AND c.expected_delta IS NOT NULL AND c.objective_id IS NOT NULL AND c.key_result_id IS NOT NULL
        AND NOT EXISTS (SELECT 1 FROM integrations i WHERE i.work_item_id=l.work_item_id
            AND i.commit_sha=l.merge_commit_sha AND i.objective_id=c.objective_id AND i.key_result_id=c.key_result_id)
), ratios AS (
    SELECT objective_id,key_result_id,current,
        CASE WHEN count(movement)=count(*) AND count(usd)=count(*) AND sum(movement)>0
             THEN (sum(usd) / sum(movement))::float8 END AS ratio
    FROM measured GROUP BY 1,2,3
)
SELECT objective_id,key_result_id,max(ratio) FILTER (WHERE NOT current),
       max(ratio) FILTER (WHERE current)
FROM ratios GROUP BY 1,2 ORDER BY 1,2 LIMIT 125";

pub(super) async fn report<Z: TimeZone>(
    pool: &PgPool, org: &str, project: &str, date: NaiveDate, zone: &Z, cutoff: DateTime<Utc>,
) -> Result<Vec<MonthlyOutcomeCost>, sqlx::Error> {
    let Some((from, to)) = super::reviews::monthly_bounds(date, zone) else { return Ok(Vec::new()) };
    let Some(prior) = date.with_day(1).and_then(|d| d.pred_opt()).and_then(|d| d.with_day(1))
        .and_then(|d| d.pred_opt()).and_then(|d| d.with_day(1)) else { return Ok(Vec::new()) };
    let rows: Vec<(String, String, Option<f64>, Option<f64>)> = sqlx::query_as(TREND)
        .bind(org).bind(project).bind(due(prior, zone)).bind(from).bind(to).bind(cutoff)
        .fetch_all(pool).await?;
    Ok(rows.into_iter().map(|(objective_id, key_result_id, previous, current)| MonthlyOutcomeCost {
        objective_id, key_result_id, from, to, usd_per_point: Measure::of(&[previous, current]),
    }).collect())
}
