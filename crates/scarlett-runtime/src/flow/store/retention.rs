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

const PURGE_RUNS_MAX: i64 = 4096;

#[derive(Debug, Default, PartialEq, Eq)]
pub struct PurgeReport {
    pub deleted: usize,
    pub skipped_lineages: usize,
}

pub async fn purge_report(pool: &PgPool, age_ms: i64, limit: i64) -> Result<PurgeReport, sqlx::Error> {
    purge_lineages(pool, age_ms, limit, None).await
}

async fn purge_inner(
    pool: &PgPool,
    age_ms: i64,
    limit: i64,
    version: Option<i32>,
) -> Result<usize, sqlx::Error> {
    Ok(purge_lineages(pool, age_ms, limit, version).await?.deleted)
}

async fn purge_lineages(
    pool: &PgPool,
    age_ms: i64,
    limit: i64,
    version: Option<i32>,
) -> Result<PurgeReport, sqlx::Error> {
    let mut report = PurgeReport::default();
    if age_ms < 0 || limit <= 0 {
        return Ok(report);
    }
    let limit = limit.min(PURGE_RUNS_MAX);
    let mut tx = pool.begin().await?;
    let roots: Vec<Uuid> = sqlx::query_scalar(
        "SELECT r.run_id FROM flow.run r JOIN flow.shard h USING (shard, engine_version) \
         WHERE r.parent_run IS NULL AND r.status IN ('success','failed','cancelled') \
         AND r.finished_at <= now() - make_interval(secs => ($1::bigint)::double precision / 1000.0) \
         AND ($2::integer IS NULL OR r.engine_version=$2) \
         ORDER BY r.finished_at, r.run_id LIMIT $3 FOR UPDATE OF r SKIP LOCKED",
    ).bind(age_ms).bind(version).bind(PURGE_RUNS_MAX).fetch_all(&mut *tx).await?;
    let mut digests = Vec::new();
    for root in roots {
        let remaining = limit - i64::try_from(report.deleted).map_err(|_| sqlx::Error::Protocol("purge count overflow".into()))?;
        if remaining == 0 { break; }
        let rows = sqlx::query(
            "WITH RECURSIVE family AS (SELECT run_id, 0 AS depth FROM flow.run WHERE run_id=$1 \
             UNION ALL SELECT child.run_id, f.depth + 1 FROM flow.run child JOIN family f ON child.parent_run=f.run_id WHERE f.depth < 9) \
             SELECT r.run_id, r.graph_digest, f.depth, \
             (r.status IN ('success','failed','cancelled') AND r.finished_at IS NOT NULL \
              AND r.finished_at <= now() - make_interval(secs => ($2::bigint)::double precision / 1000.0) \
              AND ($3::integer IS NULL OR r.engine_version=$3) \
              AND EXISTS (SELECT 1 FROM flow.shard h WHERE h.shard=r.shard AND h.engine_version=r.engine_version) \
              AND NOT EXISTS (SELECT 1 FROM flow.step s WHERE s.run_id=r.run_id AND s.state IN ('queued','running')) \
              AND NOT EXISTS (SELECT 1 FROM flow.timer t WHERE t.run_id=r.run_id) \
              AND NOT EXISTS (SELECT 1 FROM flow.scope sc WHERE sc.run_id=r.run_id AND (sc.state IN ('acquiring','held','releasing') OR sc.sandbox_ref IS NOT NULL)) \
              AND (f.depth < 9 OR NOT EXISTS (SELECT 1 FROM flow.run c WHERE c.parent_run=r.run_id))) AS eligible \
             FROM flow.run r JOIN family f USING (run_id) LIMIT $4 FOR UPDATE OF r",
        ).bind(root).bind(age_ms).bind(version).bind(remaining + 1).fetch_all(&mut *tx).await?;
        if rows.len() > usize::try_from(remaining).map_err(|_| sqlx::Error::Protocol("purge limit overflow".into()))? {
            report.skipped_lineages += 1;
            continue;
        }
        let mut levels = vec![Vec::new(); 10];
        let mut family_digests = Vec::new();
        let mut eligible = true;
        for row in rows {
            eligible &= row.try_get::<bool, _>("eligible")?;
            let depth = usize::try_from(row.try_get::<i32, _>("depth")?)
                .map_err(|_| sqlx::Error::Protocol("invalid lineage depth".into()))?;
            levels.get_mut(depth).ok_or_else(|| sqlx::Error::Protocol("invalid lineage depth".into()))?
                .push(row.try_get::<Uuid, _>("run_id")?);
            if version.is_some() { family_digests.push(row.try_get::<Vec<u8>, _>("graph_digest")?); }
        }
        if !eligible { continue; }
        for ids in levels.iter().rev().filter(|ids| !ids.is_empty()) {
            let removed = sqlx::query("DELETE FROM flow.run WHERE run_id = ANY($1)")
                .bind(ids).execute(&mut *tx).await?.rows_affected();
            report.deleted += usize::try_from(removed).map_err(|_| sqlx::Error::Protocol("purge count overflow".into()))?;
        }
        digests.extend(family_digests);
    }
    let graph_rows = purge_graph_rows(&mut tx, version, &digests, limit).await?;
    purge_graphs(&mut tx, graph_rows).await?;
    tx.commit().await?;
    Ok(report)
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
