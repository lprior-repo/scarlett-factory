use sqlx::{PgPool, Postgres, Row, Transaction};

use super::types::{Lease, Save};

pub(super) async fn reserve_batch(
    tx: &mut Transaction<'_, Postgres>,
    batch: &[(&Lease, &Save)],
) -> Result<bool, sqlx::Error> {
    let mut run_ids = Vec::with_capacity(batch.len());
    let mut costs = Vec::with_capacity(batch.len());
    for (lease, save) in batch {
        if save.reserve < 0 {
            return Err(sqlx::Error::Protocol("negative budget reserve".into()));
        }
        if save.reserve == 0 {
            continue;
        }
        run_ids.push(lease.run_id);
        costs.push(save.reserve);
    }
    if run_ids.is_empty() {
        return Ok(true);
    }

    let granted: bool = sqlx::query_scalar(
        "WITH input(run_id, cost) AS (
             SELECT * FROM unnest($1::uuid[], $2::bigint[])
         ), projects AS (
             SELECT r.project_id, sum(i.cost::numeric) AS cost
             FROM input i
             JOIN flow.run r ON r.run_id = i.run_id
             GROUP BY r.project_id
         ), locked AS MATERIALIZED (
             SELECT b.project_id, b.ceiling, b.reserved, p.cost
             FROM projects p
             JOIN flow.budget b ON b.project_id = p.project_id
             ORDER BY b.project_id
             FOR UPDATE
         ), eligible AS (
             SELECT count(*) AS count
             FROM locked
             WHERE cost <= (ceiling - reserved)::numeric
         ), updated AS (
             UPDATE flow.budget b
             SET reserved = b.reserved + l.cost::bigint
             FROM locked l, eligible e
             WHERE b.project_id = l.project_id
               AND e.count = (SELECT count(*) FROM projects)
             RETURNING 1
         )
         SELECT (SELECT count(*) FROM updated) = (SELECT count(*) FROM projects)",
    )
    .bind(run_ids)
    .bind(costs)
    .fetch_one(&mut **tx)
    .await?;
    Ok(granted)
}

pub async fn remaining(pool: &PgPool, project: &str) -> Result<Option<i64>, sqlx::Error> {
    let row = sqlx::query(
        "SELECT ceiling - reserved AS remaining
         FROM flow.budget
         WHERE project_id = $1",
    )
    .bind(project)
    .fetch_optional(pool)
    .await?;
    row.map(|row| row.try_get("remaining")).transpose()
}
