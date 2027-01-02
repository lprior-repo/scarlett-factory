use std::sync::atomic::{AtomicU64, Ordering};

use sqlx::{PgPool, Row};

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Metrics {
    pub waiting: Vec<(i16, i64)>,
    pub queue_age_ms: Vec<(String, i64)>,
    pub halted: i64,
    pub live_unsupported: Vec<(i32, i64)>,
}

impl Metrics {
    pub fn from_parts(
        waiting: Vec<(i16, i64)>,
        queue_age_ms: Vec<(String, i64)>,
        halted: i64,
        live_unsupported: Vec<(i32, i64)>,
    ) -> Self {
        let mut waiting = waiting;
        waiting.sort_unstable_by_key(|(shard, _)| *shard);
        let mut queue_age_ms = queue_age_ms;
        queue_age_ms.sort_unstable_by(|left, right| left.0.cmp(&right.0));
        for age in queue_age_ms.iter_mut().map(|(_, age)| age) {
            *age = (*age).max(0);
        }
        let mut live_unsupported = live_unsupported;
        live_unsupported.sort_unstable_by_key(|(version, _)| *version);
        assert!(waiting.is_sorted_by_key(|(shard, _)| *shard));
        assert!(queue_age_ms.is_sorted_by(|left, right| left.0 <= right.0));
        assert!(queue_age_ms.iter().all(|(_, age)| *age >= 0));
        assert!(live_unsupported.is_sorted_by_key(|(version, _)| *version));
        Self {
            waiting,
            queue_age_ms,
            halted,
            live_unsupported,
        }
    }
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

pub async fn unsupported(pool: &PgPool, supported: &[i32]) -> Result<Vec<(i32, i64)>, sqlx::Error> {
    let rows = sqlx::query(
        "SELECT r.engine_version, count(*)::bigint AS runs
         FROM flow.run r
         JOIN flow.shard s ON s.shard = r.shard
         WHERE r.status IN ('running','waiting-budget')
           AND NOT (r.engine_version = ANY($1::integer[]))
           AND s.engine_version = r.engine_version
           AND NOT (
               s.lease_owner IS NOT NULL
               AND s.lease_until > clock_timestamp()
           )
         GROUP BY r.engine_version
         ORDER BY r.engine_version ASC",
    )
    .bind(supported)
    .fetch_all(pool)
    .await?;
    let mut results = Vec::with_capacity(rows.len());
    for row in rows {
        results.push((row.try_get("engine_version")?, row.try_get("runs")?));
    }
    assert!(results.is_sorted_by_key(|(version, _)| *version));
    assert!(
        results
            .iter()
            .all(|(version, _)| !supported.contains(version))
    );
    Ok(results)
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
    let mut queue_age_ms: Vec<(String, i64)> = Vec::with_capacity(queue_rows.len());
    for row in queue_rows {
        queue_age_ms.push((row.try_get("queue")?, row.try_get("age_ms")?));
    }

    let halted = sqlx::query_scalar::<_, i64>(
        "SELECT count(*)::bigint FROM flow.run WHERE status = 'halted'",
    )
    .fetch_one(pool)
    .await?;

    assert!(waiting.is_sorted_by_key(|(shard, _)| *shard));
    assert!(queue_age_ms.is_sorted_by(|left, right| left.0 <= right.0));
    assert!(queue_age_ms.iter().all(|(_, age)| *age >= 0));
    Ok(Metrics {
        waiting,
        queue_age_ms,
        halted,
        live_unsupported: Vec::new(),
    })
}

pub async fn sample_with(pool: &PgPool, supported: &[i32]) -> Result<Metrics, sqlx::Error> {
    let mut metrics = sample(pool).await?;
    metrics.live_unsupported = unsupported(pool, supported).await?;
    assert!(
        metrics
            .live_unsupported
            .is_sorted_by_key(|(version, _)| *version)
    );
    assert!(
        metrics
            .live_unsupported
            .iter()
            .all(|(version, _)| !supported.contains(version))
    );
    Ok(metrics)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counters_default_to_zero() {
        let counters = Counters::default();
        assert_eq!(counters.counts(), (0, 0, 0));
    }

    #[test]
    fn counters_committed_counts_one_commit_and_runs() {
        let counters = Counters::default();
        counters.committed(2);
        assert_eq!(counters.counts(), (1, 2, 0));
        counters.committed(1);
        assert_eq!(counters.counts(), (2, 3, 0));
    }

    #[test]
    fn counters_committed_batch_accumulates_commits_and_runs() {
        let counters = Counters::default();
        counters.committed_batch(3, 5);
        assert_eq!(counters.counts(), (3, 5, 0));
        counters.committed_batch(1, 2);
        assert_eq!(counters.counts(), (4, 7, 0));
    }

    #[test]
    fn counters_refused_counts_refused_saves() {
        let counters = Counters::default();
        counters.refused(3);
        assert_eq!(counters.counts(), (0, 0, 3));
        counters.refused(1);
        assert_eq!(counters.counts(), (0, 0, 4));
    }

    #[test]
    fn counters_add_saturates_at_u64_max() {
        let counters = Counters::default();
        counters.committed_batch(u64::MAX, u64::MAX);
        counters.committed(1);
        assert_eq!(counters.counts(), (u64::MAX, u64::MAX, 0));
    }

    #[test]
    fn metrics_from_parts_sorts_and_clamps() {
        let metrics = Metrics::from_parts(
            vec![(2, 1), (1, 3), (2, 4)],
            vec![("model".to_owned(), 11_000), ("cpu".to_owned(), -5)],
            1,
            vec![(7, 2), (3, 1)],
        );
        assert_eq!(metrics.waiting, vec![(1, 3), (2, 1), (2, 4)]);
        assert_eq!(
            metrics.queue_age_ms,
            vec![("cpu".to_owned(), 0), ("model".to_owned(), 11_000)]
        );
        assert_eq!(metrics.halted, 1);
        assert_eq!(metrics.live_unsupported, vec![(3, 1), (7, 2)]);
    }

    #[test]
    fn metrics_default_is_empty() {
        let metrics = Metrics::default();
        assert!(metrics.waiting.is_empty());
        assert!(metrics.queue_age_ms.is_empty());
        assert_eq!(metrics.halted, 0);
        assert!(metrics.live_unsupported.is_empty());
    }
}
