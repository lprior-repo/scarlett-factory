use std::collections::BTreeMap;

use sqlx::{PgPool, Row};
use uuid::Uuid;

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Metrics {
    pub ready: i64,
    pub halted: i64,
    pub queue_age_ms: BTreeMap<String, i64>,
}

pub async fn purge_expired(pool: &PgPool, limit: i64) -> Result<usize, sqlx::Error> {
    purge(pool, 90 * 24 * 60 * 60 * 1000, limit).await
}

pub(crate) async fn purge_version(
    pool: &PgPool,
    limit: i64,
    version: i32,
) -> Result<usize, sqlx::Error> {
    purge_inner(pool, 90 * 24 * 60 * 60 * 1000, limit, Some(version)).await
}

pub async fn purge(pool: &PgPool, age_ms: i64, limit: i64) -> Result<usize, sqlx::Error> {
    purge_inner(pool, age_ms, limit, None).await
}

async fn purge_inner(
    pool: &PgPool,
    age_ms: i64,
    limit: i64,
    version: Option<i32>,
) -> Result<usize, sqlx::Error> {
    if age_ms < 0 || limit <= 0 {
        return Ok(0);
    }
    assert!(limit > 0, "purge requires a positive batch limit");
    let limit_usize = match usize::try_from(limit) {
        Ok(value) => value,
        Err(_) => return Ok(0),
    };
    assert!(
        limit_usize > 0,
        "purge requires a representable batch limit"
    );
    let mut tx = pool.begin().await?;
    let mut deleted = 0usize;
    let mut purged_graph_digests = Vec::new();
    while deleted < limit_usize {
        let candidate = sqlx::query(
            "SELECT r.run_id, r.graph_digest FROM flow.run r \
             JOIN flow.shard h USING (shard, engine_version) \
             WHERE r.status IN ('success', 'failed', 'cancelled') \
               AND r.finished_at IS NOT NULL \
               AND r.finished_at <= now() - make_interval(secs => ($1::bigint)::double precision / 1000.0) \
               AND ($2::integer IS NULL OR r.engine_version = $2) \
               AND NOT EXISTS (SELECT 1 FROM flow.run child WHERE child.parent_run = r.run_id) \
               AND NOT EXISTS (SELECT 1 FROM flow.run parent \
                               WHERE parent.run_id = r.parent_run \
                                 AND (parent.status IN ('running', 'halted') \
                                      OR EXISTS (SELECT 1 FROM flow.scope psc \
                                                 WHERE psc.run_id = parent.run_id \
                                                   AND (psc.state IN ('acquiring', 'held', 'releasing') OR psc.sandbox_ref IS NOT NULL)))) \
               AND NOT EXISTS (SELECT 1 FROM flow.step s WHERE s.run_id = r.run_id AND s.state IN ('queued', 'running')) \
               AND NOT EXISTS (SELECT 1 FROM flow.timer t WHERE t.run_id = r.run_id) \
               AND NOT EXISTS (SELECT 1 FROM flow.scope sc WHERE sc.run_id = r.run_id AND (sc.state IN ('acquiring', 'held', 'releasing') OR sc.sandbox_ref IS NOT NULL)) \
             ORDER BY r.finished_at ASC, r.run_id ASC LIMIT 1 FOR UPDATE OF r SKIP LOCKED",
        )
        .bind(age_ms)
        .bind(version)
        .fetch_optional(&mut *tx)
        .await?;
        let Some(row) = candidate else { break };
        let run_id: Uuid = row.try_get("run_id")?;
        let graph_digest: Vec<u8> = row.try_get("graph_digest")?;
        let removed = sqlx::query(
            "DELETE FROM flow.run r USING flow.shard h WHERE r.run_id = $1 \
             AND h.shard=r.shard AND h.engine_version=r.engine_version \
             AND r.status IN ('success', 'failed', 'cancelled') \
             AND r.finished_at IS NOT NULL \
             AND r.finished_at <= now() - make_interval(secs => ($2::bigint)::double precision / 1000.0) \
             AND ($3::integer IS NULL OR r.engine_version = $3) \
             AND NOT EXISTS (SELECT 1 FROM flow.run child WHERE child.parent_run = r.run_id) \
             AND NOT EXISTS (SELECT 1 FROM flow.run parent \
                             WHERE parent.run_id = r.parent_run \
                               AND (parent.status IN ('running', 'halted') \
                                    OR EXISTS (SELECT 1 FROM flow.scope psc \
                                               WHERE psc.run_id = parent.run_id \
                                                 AND (psc.state IN ('acquiring', 'held', 'releasing') OR psc.sandbox_ref IS NOT NULL)))) \
             AND NOT EXISTS (SELECT 1 FROM flow.step s WHERE s.run_id = r.run_id AND s.state IN ('queued', 'running')) \
             AND NOT EXISTS (SELECT 1 FROM flow.timer t WHERE t.run_id = r.run_id) \
             AND NOT EXISTS (SELECT 1 FROM flow.scope sc WHERE sc.run_id = r.run_id AND (sc.state IN ('acquiring', 'held', 'releasing') OR sc.sandbox_ref IS NOT NULL))",
        )
        .bind(run_id)
        .bind(age_ms)
        .bind(version)
        .execute(&mut *tx)
        .await?
        .rows_affected();
        if removed != 1 {
            break;
        }
        deleted += 1;
        assert!(
            deleted <= limit_usize,
            "purge deleted more runs than requested"
        );
        if version.is_some() {
            purged_graph_digests.push(graph_digest);
        }
    }
    let graph_rows = if version.is_some() {
        if purged_graph_digests.is_empty() {
            Vec::new()
        } else {
            sqlx::query(
                "SELECT g.digest FROM flow.graph g \
                 WHERE g.digest = ANY($1::bytea[]) \
                   AND NOT EXISTS (SELECT 1 FROM flow.run r WHERE r.graph_digest = g.digest) \
                 ORDER BY g.digest ASC LIMIT $2 FOR UPDATE OF g SKIP LOCKED",
            )
            .bind(&purged_graph_digests)
            .bind(limit)
            .fetch_all(&mut *tx)
            .await?
        }
    } else {
        sqlx::query(
            "SELECT g.digest FROM flow.graph g \
             WHERE NOT EXISTS (SELECT 1 FROM flow.run r WHERE r.graph_digest = g.digest) \
             ORDER BY g.digest ASC LIMIT $1 FOR UPDATE OF g SKIP LOCKED",
        )
        .bind(limit)
        .fetch_all(&mut *tx)
        .await?
    };
    if !graph_rows.is_empty() {
        let graph_digests = graph_rows
            .into_iter()
            .map(|row| row.try_get::<Vec<u8>, _>("digest"))
            .collect::<Result<Vec<_>, _>>()?;
        sqlx::query(
            "DELETE FROM flow.graph g \
             WHERE g.digest = ANY($1::bytea[]) \
               AND NOT EXISTS (SELECT 1 FROM flow.run r WHERE r.graph_digest = g.digest)",
        )
        .bind(graph_digests)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(deleted)
}

pub async fn metrics(pool: &PgPool) -> Result<Metrics, sqlx::Error> {
    let ready =
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM flow.inbox WHERE applied_at IS NULL")
            .fetch_one(pool)
            .await?;
    let halted =
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM flow.run WHERE status = 'halted'")
            .fetch_one(pool)
            .await?;
    let rows = sqlx::query(
        "SELECT queue, GREATEST(0::bigint, (EXTRACT(EPOCH FROM (statement_timestamp() - MIN(created_at))) * 1000)::bigint) AS age_ms \
         FROM flow.step WHERE state IN ('queued', 'running') \
         GROUP BY queue ORDER BY queue ASC",
    )
    .fetch_all(pool)
    .await?;
    let mut queue_age_ms = BTreeMap::new();
    for row in rows {
        let age = row.try_get::<i64, _>("age_ms")?;
        assert!(age >= 0, "queue age must never be negative");
        queue_age_ms.insert(row.try_get("queue")?, age);
    }
    Ok(Metrics {
        ready,
        halted,
        queue_age_ms,
    })
}
