use super::group::{self, CommitFailure, GroupResult};
use super::observability::Counters;
use super::types::{Lease, Save};
use futures_util::stream::{FuturesUnordered, StreamExt};
use sqlx::PgPool;
use std::sync::Arc;
use tokio::sync::{mpsc, oneshot};

const MAX_GROUP: usize = 512;
const ACK_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

struct Item {
    lease: Lease,
    save: Save,
    reply: oneshot::Sender<Result<Receipt, sqlx::Error>>,
    acknowledged: oneshot::Receiver<()>,
}

#[derive(Clone)]
pub struct Writer {
    tx: mpsc::Sender<Item>,
    pool: PgPool,
    counters: Arc<Counters>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Receipt {
    Saved,
    Halted,
    Stale,
    Refresh,
}

impl Writer {
    pub fn spawn(pool: PgPool, capacity: usize) -> (Self, tokio::task::JoinHandle<()>) {
        let channel_capacity = capacity.max(1);
        let (tx, rx) = mpsc::channel(channel_capacity);
        let counters = Arc::new(Counters::default());
        let writer = Self {
            tx,
            pool: pool.clone(),
            counters: Arc::clone(&counters),
        };
        let handle = crate::background::spawn(run(pool, rx, counters));
        (writer, handle)
    }

    pub async fn submit(&self, lease: Lease, save: Save) -> Result<Receipt, sqlx::Error> {
        let (reply, result) = oneshot::channel();
        let (ack, acknowledged) = oneshot::channel();
        let item = Item {
            lease,
            save,
            reply,
            acknowledged,
        };
        if let Err(error) = self.tx.send(item).await {
            expire(&self.pool, &error.0.lease).await;
            return Err(sqlx::Error::Protocol("writer is closed".to_owned()));
        }
        match result.await {
            Ok(Ok(receipt)) => {
                let _ = ack.send(());
                assert!(matches!(
                    receipt,
                    Receipt::Saved | Receipt::Halted | Receipt::Stale | Receipt::Refresh
                ));
                Ok(receipt)
            }
            Ok(Err(error)) => Err(error),
            Err(_) => Err(sqlx::Error::Protocol(
                "writer stopped before commit".to_owned(),
            )),
        }
    }

    pub fn counters(&self) -> &Counters {
        &self.counters
    }
}

async fn run(pool: PgPool, mut rx: mpsc::Receiver<Item>, counters: Arc<Counters>) {
    while let Some(first) = rx.recv().await {
        let mut seen_runs: std::collections::BTreeSet<uuid::Uuid> =
            std::collections::BTreeSet::new();
        seen_runs.insert(first.lease.run_id);
        let mut pending = vec![first];
        while pending.len() < MAX_GROUP {
            match rx.try_recv() {
                Ok(item) => {
                    if seen_runs.contains(&item.lease.run_id) {
                        flush(&pool, &mut pending, &counters).await;
                        seen_runs.clear();
                    }
                    seen_runs.insert(item.lease.run_id);
                    pending.push(item);
                }
                Err(mpsc::error::TryRecvError::Empty) => break,
                Err(mpsc::error::TryRecvError::Disconnected) => break,
            }
        }
        assert!(!pending.is_empty());
        assert!(pending.len() <= MAX_GROUP);
        flush(&pool, &mut pending, &counters).await;
        seen_runs.clear();
        assert!(pending.is_empty());
    }
}

fn counter_value(items: usize) -> u64 {
    u64::try_from(items).map_or(u64::MAX, std::convert::identity)
}

async fn flush(pool: &PgPool, pending: &mut Vec<Item>, counters: &Counters) {
    assert!(!pending.is_empty());
    assert!(pending.len() <= MAX_GROUP);
    let batch_len = pending.len();
    let batch: Vec<(&Lease, &Save)> = pending
        .iter()
        .map(|item| (&item.lease, &item.save))
        .collect();
    assert!(batch.len() == batch_len);
    assert!(batch.len() <= MAX_GROUP);
    let mut result = GroupResult::default();
    let failure = group::commit_into(pool, &batch, &mut result, true)
        .await
        .err();
    let uncertain_saved = failure
        .as_ref()
        .map_or(0, |error| counter_value(error.revoked_saved.len()));
    let saved = counter_value(result.saved.len());
    let refused = counter_value(result.halted.len() + result.stale.len() + result.refresh.len())
        + uncertain_saved;
    if saved > 0 {
        counters.committed_batch(result.commits, saved);
    }
    if refused > 0 {
        counters.refused(refused);
    }
    settle(pool, pending, &result, failure.as_ref()).await;
}

fn receipt_for(
    item: &Item,
    result: &GroupResult,
    failure: Option<&CommitFailure>,
) -> Option<Receipt> {
    assert!(result.saved.len() <= MAX_GROUP);
    assert!(result.halted.len() <= MAX_GROUP);
    assert!(result.stale.len() <= MAX_GROUP);
    assert!(result.refresh.len() <= MAX_GROUP);
    let run_id = item.lease.run_id;
    if result.saved.contains(&run_id) {
        let revoked = failure.is_some_and(|error| error.revoked_saved.contains(&run_id));
        return Some(if revoked {
            Receipt::Stale
        } else {
            Receipt::Saved
        });
    }
    if result.halted.contains(&run_id) {
        return Some(Receipt::Halted);
    }
    if result.stale.contains(&run_id) {
        return Some(Receipt::Stale);
    }
    if result.refresh.contains(&run_id) {
        return Some(Receipt::Refresh);
    }
    None
}

async fn settle(
    pool: &PgPool,
    pending: &mut Vec<Item>,
    result: &GroupResult,
    failure: Option<&CommitFailure>,
) {
    let mut acknowledgements = Vec::new();
    let mut deferred_expiry = Vec::new();
    for item in pending.drain(..) {
        let Some(receipt) = receipt_for(&item, result, failure) else {
            let message = match failure {
                Some(error) => error.error.to_string(),
                None => "writer commit outcome unknown".to_owned(),
            };
            let _ = item.reply.send(Err(sqlx::Error::Protocol(message)));
            continue;
        };
        if item.reply.send(Ok(receipt)).is_ok() {
            acknowledgements.push((item.lease, item.acknowledged));
        } else {
            deferred_expiry.push(item.lease);
        }
    }
    assert!(pending.is_empty());
    expire_abandoned(acknowledgements, deferred_expiry, |lease| async move {
        expire(pool, &lease).await;
    }).await;
}

async fn expire_abandoned<F, Fut>(
    acknowledgements: Vec<(Lease, oneshot::Receiver<()>)>,
    deferred: Vec<Lease>,
    expire_lease: F,
) where
    F: Fn(Lease) -> Fut,
    Fut: Future<Output = ()>,
{
    let mut waits = acknowledgement_waits(acknowledgements);
    let mut expiries = FuturesUnordered::new();
    for lease in deferred {
        expiries.push(expire_lease(lease));
    }
    while !waits.is_empty() || !expiries.is_empty() {
        tokio::select! {
            Some(lease) = waits.next(), if !waits.is_empty() => {
                if let Some(lease) = lease {
                    expiries.push(expire_lease(lease));
                }
            }
            Some(()) = expiries.next(), if !expiries.is_empty() => {}
        }
    }
}

fn acknowledgement_waits(
    acknowledgements: Vec<(Lease, oneshot::Receiver<()>)>,
) -> FuturesUnordered<impl Future<Output = Option<Lease>>> {
    acknowledgements
        .into_iter()
        .map(|(lease, acknowledged)| async move {
            match tokio::time::timeout(ACK_TIMEOUT, acknowledged).await {
                Ok(Ok(())) => None,
                Ok(Err(_)) | Err(_) => Some(lease),
            }
        })
        .collect()
}

async fn expire(pool: &PgPool, lease: &Lease) {
    let _ = sqlx::query(
        "UPDATE flow.shard SET lease_until = clock_timestamp() WHERE shard = $1 AND lease_no = $2 AND lease_owner = $3",
    )
    .bind(lease.shard)
    .bind(lease.lease_no)
    .bind(&lease.owner)
    .execute(pool)
    .await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    fn lease(shard: i16) -> Lease {
        Lease {
            shard,
            run_id: Uuid::new_v4(),
            execution: 0,
            next_seq: 0,
            lease_no: 1,
            owner: "owner".into(),
            digest: vec![],
            version: 1,
        }
    }

    #[tokio::test]
    async fn blocked_expiry_does_not_delay_other_abandoned_receipts() {
        let (lost, acknowledgement) = oneshot::channel();
        drop(lost);
        let (started, mut observed) = mpsc::unbounded_channel();
        let (release, blocked) = tokio::sync::watch::channel(false);
        let task = tokio::spawn(expire_abandoned(
            vec![(lease(2), acknowledgement)],
            vec![lease(1)],
            move |lease| {
                let started = started.clone();
                let mut blocked = blocked.clone();
                async move {
                    let _ = started.send(lease.shard);
                    if lease.shard == 1 {
                        let _ = blocked.changed().await;
                    }
                }
            },
        ));
        let first = observed.recv().await.expect("first expiry");
        let second = observed.recv().await.expect("second expiry");
        assert_ne!(first, second);
        release.send(true).expect("release expiry");
        task.await.expect("expiry task");
    }

    #[tokio::test(start_paused = true)]
    async fn lost_acknowledgements_do_not_delay_other_fences() {
        let (_held, first) = oneshot::channel();
        let (lost, second) = oneshot::channel();
        drop(lost);
        let mut waits = acknowledgement_waits(vec![(lease(1), first), (lease(2), second)]);
        let immediate = waits.next().await.flatten().expect("lost acknowledgement");
        assert_eq!(immediate.shard, 2);
        tokio::time::advance(ACK_TIMEOUT).await;
        let timed_out = waits
            .next()
            .await
            .flatten()
            .expect("timed out acknowledgement");
        assert_eq!(timed_out.shard, 1);
    }
}
