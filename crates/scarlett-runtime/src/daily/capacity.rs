use chrono::{Datelike, NaiveDate};
use scarlett_core::daily::reviews::MonthlyCapacity;
use sqlx::PgPool;

pub(super) async fn report(
    pool: &PgPool, org: &str, project: &str, date: NaiveDate,
) -> Result<Vec<MonthlyCapacity>, sqlx::Error> {
    let Some(end) = date.with_day(1) else { return Ok(Vec::new()) };
    let Some(start) = end.pred_opt().and_then(|day| day.with_day(1)) else { return Ok(Vec::new()) };
    let Some(prior) = start.pred_opt().and_then(|day| day.with_day(1)) else { return Ok(Vec::new()) };
    let (prior, from, to) = (prior.and_time(chrono::NaiveTime::MIN).and_utc(),
        start.and_time(chrono::NaiveTime::MIN).and_utc(),
        end.and_time(chrono::NaiveTime::MIN).and_utc());
    let rows: Vec<(String, String, i64, i64, i64)> = sqlx::query_as(
        "WITH weights AS (SELECT * FROM unnest($6::text[],$7::bigint[]) AS w(size,weight)), \
         landings AS (SELECT lane, COALESCE(route_variant,landing_tier) AS landing_tier, work_item_id, landed_at, run_id, size \
         FROM public.factory_work_item_landings WHERE org_id=$1 AND factory_project_id=$2 AND planned AND lane IS NOT NULL AND landed_at < $5), \
         items AS (SELECT DISTINCT ON (l.lane,l.landing_tier,l.work_item_id) l.lane,l.landing_tier,l.work_item_id,l.landed_at,w.weight \
         FROM landings l JOIN weights w ON w.size=l.size \
         WHERE l.landing_tier IS NOT NULL ORDER BY l.lane,l.landing_tier,l.work_item_id,l.landed_at,l.run_id) \
         SELECT lane,landing_tier,count(*),COALESCE(sum(weight) FILTER (WHERE landed_at >= $3),0)::bigint, \
         COALESCE(sum(weight) FILTER (WHERE landed_at >= $4 AND landed_at < $3),0)::bigint \
         FROM items GROUP BY lane,landing_tier ORDER BY lane,landing_tier LIMIT 500",
    ).bind(org).bind(project).bind(from).bind(prior).bind(to)
     .bind(scarlett_core::capacity::SIZE_WEIGHTS.map(|(size, _)| size).as_slice())
     .bind(scarlett_core::capacity::SIZE_WEIGHTS.map(|(_, weight)| weight).as_slice())
     .fetch_all(pool).await?;
    Ok(rows.into_iter().map(|(lane, tier, samples, current, previous)| MonthlyCapacity {
        lane, tier, from, to, planned_merges: current, previous_planned_merges: previous,
        next_capacity: (samples >= 10).then_some(current),
    }).collect())
}
