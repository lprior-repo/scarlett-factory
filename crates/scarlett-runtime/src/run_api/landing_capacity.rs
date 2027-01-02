use chrono::{DateTime, Utc};
use sqlx::{Postgres, Transaction};

const MIN_PLANNED_MERGES: i64 = 10;

pub async fn observed(
    transaction: &mut Transaction<'_, Postgres>,
    org: &str,
    project: &str,
    lane: &str,
    tier: &str,
    from: DateTime<Utc>,
    to: DateTime<Utc>,
) -> Result<Option<i64>, sqlx::Error> {
    observed_as_of(transaction, org, project, lane, tier, from, to, to).await
}

pub(crate) async fn observed_as_of(
    transaction: &mut Transaction<'_, Postgres>,
    org: &str,
    project: &str,
    lane: &str,
    tier: &str,
    from: DateTime<Utc>,
    to: DateTime<Utc>,
    as_of: DateTime<Utc>,
) -> Result<Option<i64>, sqlx::Error> {
    let (samples, velocity): (i64, i64) = sqlx::query_as(
        "WITH weights AS (SELECT * FROM unnest($7::text[],$8::bigint[]) AS w(size,weight)),
         items AS (SELECT DISTINCT ON (l.work_item_id) l.work_item_id,l.landed_at,w.weight
         FROM public.factory_work_item_landings l JOIN weights w ON w.size=l.size
         WHERE l.org_id=$1 AND l.factory_project_id=$2 AND l.lane=$3 AND COALESCE(l.route_variant,l.landing_tier)=$4
         AND l.planned AND l.landed_at < $9 ORDER BY l.work_item_id,l.landed_at,l.run_id)
         SELECT count(*),COALESCE(sum(weight) FILTER (WHERE landed_at >= $5 AND landed_at < $6),0)::bigint FROM items",
    )
    .bind(org).bind(project).bind(lane).bind(tier).bind(from).bind(to)
    .bind(scarlett_core::capacity::SIZE_WEIGHTS.map(|(size, _)| size).as_slice())
    .bind(scarlett_core::capacity::SIZE_WEIGHTS.map(|(_, weight)| weight).as_slice())
    .bind(as_of).fetch_one(&mut **transaction).await?;
    Ok((samples >= MIN_PLANNED_MERGES).then_some(velocity))
}
