use chrono::{Datelike, NaiveDate, TimeZone};
use scarlett_core::daily::{before, due, reviews::{RoutingProposal, TierRoutingReview}};
use sqlx::PgPool;

pub(super) async fn review<Z: TimeZone>(pool: &PgPool, org_id: &str, project_id: &str, date: NaiveDate, zone: &Z) -> Result<(Vec<TierRoutingReview>, Vec<RoutingProposal>), sqlx::Error> {
    let monday = before(date, u64::from(date.weekday().num_days_from_monday()));
    let from = due(before(monday, 7), zone);
    let to = due(monday, zone);
    let rows = sqlx::query_as::<_, (String, i64, i64, i64, Option<f64>)>(
        "WITH calls AS (SELECT call_id, run_id, tier, min(requested_at) AS at, max(actual) AS actual, bool_and(state='settled' AND actual IS NOT NULL) AS priced FROM public.factory_agent_calls WHERE org_id=$1 AND project_id::text=$2 GROUP BY call_id,run_id,tier), starts AS (SELECT DISTINCT ON (run_id) run_id,tier,at FROM calls ORDER BY run_id,at,call_id), runs AS (SELECT s.run_id,s.tier AS starting_tier,s.at, bool_or(c.tier<>s.tier) AS escalated, sum(c.actual) AS cost, bool_and(c.priced) AS priced FROM starts s JOIN calls c ON c.run_id=s.run_id WHERE s.at >= $3 AND s.at < $4 GROUP BY s.run_id,s.tier,s.at), outcomes AS (SELECT DISTINCT run_id FROM public.factory_accepted_goal_runs WHERE org_id=$1 AND project_id=$2 AND accepted_at < $4) SELECT r.starting_tier,count(*)::bigint,count(*) FILTER (WHERE r.escalated)::bigint,count(*) FILTER (WHERE o.run_id IS NOT NULL)::bigint,CASE WHEN bool_and(r.priced) AND count(*) FILTER (WHERE o.run_id IS NOT NULL)>0 THEN sum(r.cost)::float8 / 1000000.0 / count(*) FILTER (WHERE o.run_id IS NOT NULL) ELSE NULL END FROM runs r LEFT JOIN outcomes o ON o.run_id=r.run_id GROUP BY r.starting_tier ORDER BY r.starting_tier LIMIT 16"
    ).bind(org_id).bind(project_id).bind(from).bind(to).fetch_all(pool).await?;
    let tiers = rows.into_iter().map(|(starting_tier, runs, escalated, outcome_points, cost_per_outcome_usd)| TierRoutingReview {
        starting_tier, runs, escalated, escalation_percent: 100.0 * escalated as f64 / runs as f64, outcome_points, cost_per_outcome_usd,
    }).collect();
    let proposals = sqlx::query_as::<_, (String, String, String, String)>("SELECT role,from_model,to_model,reason FROM public.factory_routing_recommendations WHERE org_id=$1 AND project_id::text=$2 AND status='pending' AND created_at < $3 ORDER BY created_at DESC,id DESC LIMIT 25")
        .bind(org_id).bind(project_id).bind(to).fetch_all(pool).await?.into_iter()
        .map(|(role, from_model, to_model, reason)| RoutingProposal { role, from_model, to_model, reason }).collect();
    Ok((tiers, proposals))
}
