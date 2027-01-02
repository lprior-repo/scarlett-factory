use std::collections::BTreeMap;

use sqlx::{PgPool, Postgres, Row, Transaction};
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
    for _ in 0..limit_usize {
        if !purge_one(
            &mut tx,
            age_ms,
            version,
            limit_usize,
            &mut deleted,
            &mut purged_graph_digests,
        )
        .await?
        {
            break;
        }
    }
    let graph_rows = purge_graph_rows(&mut tx, version, &purged_graph_digests, limit).await?;
    purge_graphs(&mut tx, graph_rows).await?;
    tx.commit().await?;
    Ok(deleted)
}

async fn purge_one(
    tx: &mut Transaction<'_, Postgres>,
    age_ms: i64,
    version: Option<i32>,
    limit_usize: usize,
    deleted: &mut usize,
    purged_graph_digests: &mut Vec<Vec<u8>>,
) -> Result<bool, sqlx::Error> {
    let (run_id, graph_digest) = match purge_candidate(&mut *tx, age_ms, version).await? {
        Some(pair) => pair,
        None => return Ok(false),
    };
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
    .execute(&mut **tx)
    .await?
    .rows_affected();
    if removed != 1 {
        return Ok(false);
    }
    *deleted += 1;
    assert!(
        *deleted <= limit_usize,
        "purge deleted more runs than requested"
    );
    if version.is_some() {
        purged_graph_digests.push(graph_digest);
    }
    Ok(true)
}

async fn purge_candidate(
    tx: &mut Transaction<'_, Postgres>,
    age_ms: i64,
    version: Option<i32>,
) -> Result<Option<(Uuid, Vec<u8>)>, sqlx::Error> {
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
    .fetch_optional(&mut **tx)
    .await?;
    let Some(row) = candidate else {
        return Ok(None);
    };
    Ok(Some((row.try_get("run_id")?, row.try_get("graph_digest")?)))
}

async fn purge_graph_rows(
    tx: &mut Transaction<'_, Postgres>,
    version: Option<i32>,
    purged_graph_digests: &[Vec<u8>],
    limit: i64,
) -> Result<Vec<sqlx::postgres::PgRow>, sqlx::Error> {
    Ok(match version {
        Some(_) if purged_graph_digests.is_empty() => Vec::new(),
        Some(_) => {
            sqlx::query(
                "SELECT g.digest FROM flow.graph g \
             WHERE g.digest = ANY($1::bytea[]) \
               AND NOT EXISTS (SELECT 1 FROM flow.run r WHERE r.graph_digest = g.digest) \
             ORDER BY g.digest ASC LIMIT $2 FOR UPDATE OF g SKIP LOCKED",
            )
            .bind(purged_graph_digests)
            .bind(limit)
            .fetch_all(&mut **tx)
            .await?
        }
        None => {
            sqlx::query(
                "SELECT g.digest FROM flow.graph g \
             WHERE NOT EXISTS (SELECT 1 FROM flow.run r WHERE r.graph_digest = g.digest) \
             ORDER BY g.digest ASC LIMIT $1 FOR UPDATE OF g SKIP LOCKED",
            )
            .bind(limit)
            .fetch_all(&mut **tx)
            .await?
        }
    })
}

async fn purge_graphs(
    tx: &mut Transaction<'_, Postgres>,
    graph_rows: Vec<sqlx::postgres::PgRow>,
) -> Result<(), sqlx::Error> {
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
        .execute(&mut **tx)
        .await?;
    }
    Ok(())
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
