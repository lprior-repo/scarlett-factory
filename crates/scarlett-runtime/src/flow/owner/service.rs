use std::time::Duration;

use sqlx::PgPool;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use super::{BATCH, ENGINE_VERSION, Owner, Partition, Policy, TTL_MS};
use crate::flow::store::{expiry, inbox, machines, observability, retention, shard};

const RENEW: Duration = Duration::from_secs(10);
const POLL: Duration = Duration::from_secs(1);
const TTL: Duration = Duration::from_millis(30_000);

impl Partition {
    fn busy_held(&self) -> bool {
        self.renewed.elapsed() < TTL
    }

    fn outcome_held(&self, outcome: shard::RenewOutcome) -> bool {
        match outcome {
            shard::RenewOutcome::Renewed => true,
            shard::RenewOutcome::Busy => self.busy_held(),
            shard::RenewOutcome::Lost => false,
        }
    }

    pub(super) async fn renew_if_due(&mut self, pool: &PgPool) -> Result<bool, sqlx::Error> {
        assert!(TTL_MS > 0);
        assert!(RENEW > Duration::ZERO);
        if self.renewed.elapsed() < RENEW {
            return Ok(true);
        }
        let prior = self.renewed;
        let outcome = self.renew(pool).await?;
        if outcome == shard::RenewOutcome::Renewed {
            assert!(self.renewed >= prior);
        }
        Ok(self.outcome_held(outcome))
    }

    async fn renew(&mut self, pool: &PgPool) -> Result<shard::RenewOutcome, sqlx::Error> {
        assert!(self.lease.shard >= 0);
        assert!(!self.lease.owner.is_empty());
        let now = Instant::now();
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
            if force || part.renewed.elapsed() >= RENEW {
                let outcome = part.renew(&self.pool).await?;
                if !part.outcome_held(outcome) {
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
        let result = self.serve(shutdown).await;
        let released = self.release().await;
        assert!(self.shards.is_empty());
        result.and(released)
    }

    async fn serve(&mut self, shutdown: CancellationToken) -> Result<(), sqlx::Error> {
        let batch_limit = i64::try_from(BATCH).unwrap_or(i64::MAX);
        assert!(batch_limit > 0);
        if shutdown.is_cancelled() {
            return Ok(());
        }
        let mut listener = inbox::listen(&self.pool).await?;
        let mut discover = Instant::now();
        let mut sweep = discover;
        let mut purge = discover;
        while !shutdown.is_cancelled() {
            self.renew_leases(false).await?;
            let now = Instant::now();
            if now >= discover {
                self.discover().await?;
                discover = now + POLL;
            }
            if now >= sweep {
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
            if self.tick().await? > 0 {
                continue;
            }
            let deadline = self
                .shards
                .values()
                .map(|part| part.renewed + RENEW)
                .fold(discover.min(sweep), Instant::min);
            tokio::select! {
                _ = shutdown.cancelled() => break,
                notified = inbox::wait(&mut listener, deadline.saturating_duration_since(Instant::now())) => {
                    if notified? {
                        discover = Instant::now();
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
               AND EXISTS (SELECT 1 FROM flow.run r WHERE r.shard=s.shard AND r.status='running')
             ORDER BY s.shard",
        )
        .bind(ENGINE_VERSION)
        .fetch_all(&self.pool)
        .await?;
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

    async fn release_entries(&self, entries: &[(i16, i64)]) -> Result<(), sqlx::Error> {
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
