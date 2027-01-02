use chrono::{DateTime, Utc};
use scarlett_core::daily::StationFailure;
use sqlx::PgPool;

pub(super) async fn rank(
    pool: &PgPool,
    org: &str,
    project: &str,
    from: DateTime<Utc>,
    to: DateTime<Utc>,
) -> Result<Vec<StationFailure>, sqlx::Error> {
    let rows = sqlx::query_as::<_, (String, String, i64)>(
        "SELECT role, failure_class, count(*) FROM scarlett.event \
         WHERE org_id = $1 AND factory_project_id = $2 AND kind = 'run_end' \
           AND outcome = 'error' AND role IS NOT NULL AND failure_class IS NOT NULL \
           AND at >= $3 AND at < $4 \
         GROUP BY role, failure_class ORDER BY count(*) DESC, role, failure_class LIMIT 100",
    )
    .bind(org)
    .bind(project)
    .bind(from)
    .bind(to)
    .fetch_all(pool)
    .await?;
    Ok(rows.into_iter().map(|(station, class, runs)| StationFailure { station, class, runs }).collect())
}
