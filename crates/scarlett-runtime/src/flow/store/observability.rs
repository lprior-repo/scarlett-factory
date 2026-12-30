use std::sync::atomic::{AtomicU64, Ordering};

use sqlx::{PgPool, Row};

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Metrics {
    pub waiting: Vec<(i16, i64)>,
    pub queue_age_ms: Vec<(String, i64)>,
    pub halted: i64,
}

#[derive(Debug, Default)]
pub struct Counters {
    commits: AtomicU64,
    runs: AtomicU64,
    refused: AtomicU64,
}

impl Counters {
    fn add(counter: &AtomicU64, value: u64) {
        let _ = counter.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |current| {
            Some(current.saturating_add(value))
        });
    }

    pub fn committed(&self, runs: u64) {
        self.committed_batch(1, runs);
    }

    pub(crate) fn committed_batch(&self, commits: u64, runs: u64) {
        Self::add(&self.commits, commits);
        Self::add(&self.runs, runs);
    }

    pub fn refused(&self, runs: u64) {
        Self::add(&self.refused, runs);
    }

    pub fn counts(&self) -> (u64, u64, u64) {
        (
            self.commits.load(Ordering::Relaxed),
            self.runs.load(Ordering::Relaxed),
            self.refused.load(Ordering::Relaxed),
        )
    }
}

pub async fn unsupported(
    pool: &PgPool,
    supported: &[i32],
) -> Result<Vec<(i32, i64)>, sqlx::Error> {
    let rows = sqlx::query(
        "SELECT r.engine_version, count(*)::bigint AS runs
         FROM flow.run r
         JOIN flow.shard s ON s.shard = r.shard
         WHERE r.status = 'running'
           AND NOT (r.engine_version = ANY($1::integer[]))
           AND s.engine_version = r.engine_version
           AND NOT (
               s.lease_owner IS NOT NULL
               AND s.lease_until > clock_timestamp()
               AND r.engine_version = ANY(s.versions)
           )
         GROUP BY r.engine_version
         ORDER BY r.engine_version ASC",
    )
    .bind(supported)
    .fetch_all(pool)
    .await?;
    rows.into_iter()
        .map(|row| Ok((row.try_get("engine_version")?, row.try_get("runs")?)))
        .collect()
}

pub async fn sample(pool: &PgPool) -> Result<Metrics, sqlx::Error> {
    let waiting_rows = sqlx::query(
        "SELECT s.shard, count(i.inbox_id)::bigint AS waiting \
         FROM flow.shard s \
         LEFT JOIN flow.inbox i ON i.shard = s.shard AND i.applied_at IS NULL \
         GROUP BY s.shard ORDER BY s.shard ASC",
    )
    .fetch_all(pool)
    .await?;
    let mut waiting = Vec::with_capacity(waiting_rows.len());
    for row in waiting_rows {
        waiting.push((row.try_get("shard")?, row.try_get("waiting")?));
    }

    let queue_rows = sqlx::query(
        "SELECT queue, GREATEST(0::bigint, \
                (EXTRACT(EPOCH FROM (statement_timestamp() - MIN(created_at))) * 1000)::bigint) AS age_ms \
         FROM flow.step WHERE state = 'queued' \
         GROUP BY queue ORDER BY queue ASC",
    )
    .fetch_all(pool)
    .await?;
    let mut queue_age_ms = Vec::with_capacity(queue_rows.len());
    for row in queue_rows {
        queue_age_ms.push((row.try_get("queue")?, row.try_get("age_ms")?));
    }

    let halted = sqlx::query_scalar::<_, i64>(
        "SELECT count(*)::bigint FROM flow.run WHERE status = 'halted'",
    )
    .fetch_one(pool)
    .await?;

    Ok(Metrics {
        waiting,
        queue_age_ms,
        halted,
    })
}
