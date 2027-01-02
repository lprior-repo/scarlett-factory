use chrono::{Datelike, NaiveDate, TimeZone};
use scarlett_core::daily::{due, reviews::MonthlyCapacity};
use sqlx::PgPool;

pub(super) async fn report<Z: TimeZone>(
    pool: &PgPool, org: &str, project: &str, date: NaiveDate, zone: &Z,
) -> Result<Vec<MonthlyCapacity>, sqlx::Error> {
    let Some(end) = date.with_day(1) else { return Ok(Vec::new()) };
    let Some(start) = end.pred_opt().and_then(|day| day.with_day(1)) else { return Ok(Vec::new()) };
    let Some(prior) = start.pred_opt().and_then(|day| day.with_day(1)) else { return Ok(Vec::new()) };
    let (prior, from, to) = (due(prior, zone), due(start, zone), due(end, zone));
    let rows: Vec<(String, String, i64, i64, i64)> = sqlx::query_as(
        "WITH weights AS (SELECT * FROM unnest($6::text[],$7::bigint[]) AS w(size,weight)), \
         items AS (SELECT DISTINCT ON (l.lane,l.landing_tier,l.work_item_id) l.lane,l.landing_tier,l.work_item_id,l.landed_at,w.weight \
         FROM public.factory_work_item_landings l JOIN weights w ON w.size=l.size \
         WHERE l.org_id=$1 AND l.factory_project_id=$2 AND l.planned AND l.lane IS NOT NULL \
         AND l.landing_tier IS NOT NULL AND l.landed_at < $5 ORDER BY l.lane,l.landing_tier,l.work_item_id,l.landed_at) \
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
