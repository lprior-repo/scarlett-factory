use std::time::Duration;

use sqlx::PgPool;
use tokio_util::sync::CancellationToken;

use super::{BATCH, Clock, ENGINE_VERSION, Owner, Partition, Policy, TTL, TTL_MS};
use crate::flow::steps::published;
use crate::flow::store::{budget, expiry, inbox, machines, observability, retention, shard};

const RENEW: Duration = Duration::from_secs(10);
const POLL: Duration = Duration::from_secs(1);

fn outcome_held(outcome: shard::RenewOutcome, elapsed: Duration) -> bool {
    match outcome {
        shard::RenewOutcome::Renewed => true,
        shard::RenewOutcome::Busy => elapsed < TTL,
        shard::RenewOutcome::Lost => false,
    }
}

impl Partition {
    pub(super) async fn renew_if_due(&mut self, pool: &PgPool, clock: &dyn Clock) -> Result<bool, sqlx::Error> {
        assert!(TTL_MS > 0);
        assert!(RENEW > Duration::ZERO);
        if clock.monotonic().saturating_duration_since(self.renewed) < RENEW {
            return Ok(true);
        }
        let prior = self.renewed;
        let outcome = self.renew(pool, clock).await?;
        if outcome == shard::RenewOutcome::Renewed {
            assert!(self.renewed >= prior);
        }
        Ok(outcome_held(outcome, clock.monotonic().saturating_duration_since(self.renewed)))
    }

    async fn renew(&mut self, pool: &PgPool, clock: &dyn Clock) -> Result<shard::RenewOutcome, sqlx::Error> {
        assert!(self.lease.shard >= 0);
        assert!(!self.lease.owner.is_empty());
        let now = clock.monotonic();
        let outcome = shard::renew_outcome(pool, &self.lease, TTL_MS).await?;
        if outcome == shard::RenewOutcome::Renewed {
            self.renewed = now;
            assert!(self.renewed >= now);
        }
        Ok(outcome)
    }
}

impl<P: Policy> Owner<P> {
    pub async fn renew(&mut self) -> Result<bool, sqlx::Error> {
        self.renew_leases(true).await
    }

    async fn renew_leases(&mut self, force: bool) -> Result<bool, sqlx::Error> {
        let mut lost = Vec::new();
        for (&id, part) in &mut self.shards {
            if force || self.clock.monotonic().saturating_duration_since(part.renewed) >= RENEW {
                let outcome = part.renew(&self.pool, self.clock.as_ref()).await?;
                if !outcome_held(outcome, self.clock.monotonic().saturating_duration_since(part.renewed)) {
                    lost.push(id);
                }
            }
        }
        let retained = !self.shards.is_empty() && lost.is_empty();
        if !lost.is_empty() {
            let dropped: Vec<(i16, i64)> = lost
                .into_iter()
                .filter_map(|id| self.shards.remove(&id))
                .map(|part| (part.lease.shard, part.lease.lease_no))
                .collect();
            self.release_entries(&dropped).await?;
        }
        Ok(retained)
    }

    pub async fn run(&mut self, shutdown: CancellationToken) -> Result<(), sqlx::Error> {
        let lookups = published::watch(self.pool.clone(), ENGINE_VERSION, POLL);
        let result = tokio::select! {
            result = self.serve(shutdown) => result,
            never = lookups => match never {},
        };
        let released = self.release().await;
        assert!(self.shards.is_empty());
        result.and(released)
    }

    async fn serve(&mut self, shutdown: CancellationToken) -> Result<(), sqlx::Error> {
        let batch_limit = match i64::try_from(BATCH) {
            Ok(limit) => limit,
            Err(_) => i64::MAX,
        };
        assert!(batch_limit > 0);
        if shutdown.is_cancelled() {
            return Ok(());
        }
        let mut listener = inbox::listen(&self.pool).await?;
        let mut discover = self.clock.monotonic();
        let mut sweep = discover;
        let mut purge = discover;
        let mut projection_cursor = None;
        let mut projector = crate::api_runs::stages::catchup::Projector::default();
        while !shutdown.is_cancelled() {
            self.renew_leases(false).await?;
            let now = self.clock.monotonic();
            if now >= discover {
                self.discover().await?;
                discover = now + POLL;
            }
            if now >= sweep {
                let pass = projector.pass(&self.pool, projection_cursor.as_ref())
                    .await.map_err(|error| sqlx::Error::Protocol(error.to_string()))?;
                projection_cursor = if pass.scanned == crate::api_runs::stages::catchup::PAGE_LIMIT as usize {
                    pass.next
                } else {
                    None
                };
                expiry::sweep_version(&self.pool, batch_limit, ENGINE_VERSION).await?;
                machines::sweep_version(&self.pool, batch_limit, ENGINE_VERSION).await?;
                for (version, runs) in
                    observability::unsupported(&self.pool, &[ENGINE_VERSION]).await?
                {
                    tracing::warn!(version, runs, "unsupported workflow engine version");
                }
                sweep = now + POLL;
            }
            if now >= purge {
                retention::purge_version(&self.pool, batch_limit, ENGINE_VERSION).await?;
                purge = now + Duration::from_secs(3600);
            }
            if self.tick_scheduled().await? > 0 {
                continue;
            }
            let deadline = self
                .shards
                .values()
                .fold(discover.min(sweep), |deadline, part| {
                    let deadline = deadline.min(part.renewed + RENEW).min(part.timer_poll);
                    match part.timers.next_payload() {
                        Some(timer) => deadline.min(*timer),
                        None => deadline,
                    }
                });
            tokio::select! {
                _ = shutdown.cancelled() => break,
                notified = inbox::wait(&mut listener, deadline.saturating_duration_since(self.clock.monotonic())) => {
                    if notified? {
                        discover = self.clock.monotonic();
                        for part in self.shards.values_mut() {
                            part.timer_refresh = true;
                        }
                    }
                }
            }
        }
        Ok(())
    }

    async fn discover(&mut self) -> Result<(), sqlx::Error> {
        let ids: Vec<i16> = sqlx::query_scalar(
            "SELECT s.shard FROM flow.shard s WHERE s.engine_version=$1
               AND (s.lease_until IS NULL OR s.lease_until <= statement_timestamp())
               AND EXISTS (SELECT 1 FROM flow.run r WHERE r.shard=s.shard AND r.status IN ('running','waiting-budget'))
             ORDER BY s.shard",
        )
        .bind(ENGINE_VERSION)
        .fetch_all(&self.pool)
        .await?;
        budget::requeue_waiting_budget(&self.pool).await?;
        for id in ids {
            self.claim(id).await?;
        }
        Ok(())
    }

    async fn release(&mut self) -> Result<(), sqlx::Error> {
        let entries: Vec<(i16, i64)> = std::mem::take(&mut self.shards)
            .into_iter()
            .map(|(id, part)| (id, part.lease.lease_no))
            .collect();
        self.release_entries(&entries).await
    }

    pub(super) async fn release_entries(&self, entries: &[(i16, i64)]) -> Result<(), sqlx::Error> {
        if entries.is_empty() {
            return Ok(());
        }
        let (ids, leases): (Vec<_>, Vec<_>) = entries.iter().copied().unzip();
        assert_eq!(ids.len(), leases.len());
        sqlx::query(
            "UPDATE flow.shard s SET lease_until=clock_timestamp()
             FROM unnest($1::smallint[], $2::bigint[]) AS held(shard, lease_no)
             WHERE s.shard=held.shard AND s.lease_no=held.lease_no AND s.lease_owner=$3",
        )
        .bind(&ids)
        .bind(&leases)
        .bind(&self.owner)
        .execute(&self.pool)
        .await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::outcome_held;
    use crate::flow::store::shard::RenewOutcome;
    use std::time::Duration;

    #[test]
    fn busy_is_held_before_ttl() {
        assert!(outcome_held(RenewOutcome::Busy, Duration::from_millis(0)));
        assert!(outcome_held(
            RenewOutcome::Busy,
            Duration::from_millis(29_999)
        ));
    }

    #[test]
    fn busy_is_lost_at_and_after_ttl() {
        assert!(!outcome_held(
            RenewOutcome::Busy,
            Duration::from_millis(30_000)
        ));
        assert!(!outcome_held(
            RenewOutcome::Busy,
            Duration::from_millis(30_001)
        ));
    }

    #[test]
    fn renewed_is_held_at_both_ends() {
        assert!(outcome_held(
            RenewOutcome::Renewed,
            Duration::from_millis(0)
        ));
        assert!(outcome_held(
            RenewOutcome::Renewed,
            Duration::from_millis(30_001)
        ));
    }

    #[test]
    fn lost_is_lost_at_both_ends() {
        assert!(!outcome_held(RenewOutcome::Lost, Duration::from_millis(0)));
        assert!(!outcome_held(
            RenewOutcome::Lost,
            Duration::from_millis(30_001)
        ));
    }
}
