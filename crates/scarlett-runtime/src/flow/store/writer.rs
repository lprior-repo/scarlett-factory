use super::group;
use super::observability::Counters;
use super::types::{Lease, Save};
use sqlx::PgPool;
use std::collections::HashSet;
use std::sync::Arc;
use tokio::sync::{mpsc, oneshot};
const MAX_GROUP: usize = 512;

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
        let (tx, rx) = mpsc::channel(capacity.max(1));
        let counters = Arc::new(Counters::default());
        let writer = Self {
            tx,
            pool: pool.clone(),
            counters: Arc::clone(&counters),
        };
        let handle = tokio::spawn(run(pool, rx, counters));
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
            Ok(receipt) => {
                let _ = ack.send(());
                receipt
            }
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
        let mut pending = vec![first];
        while pending.len() < MAX_GROUP {
            match rx.try_recv() {
                Ok(item) => {
                    if pending
                        .iter()
                        .any(|current| current.lease.run_id == item.lease.run_id)
                    {
                        flush(&pool, &mut pending, &counters).await;
                    }
                    pending.push(item);
                }
                Err(mpsc::error::TryRecvError::Empty) => break,
                Err(mpsc::error::TryRecvError::Disconnected) => break,
            }
        }
        flush(&pool, &mut pending, &counters).await;
    }
}

async fn flush(pool: &PgPool, pending: &mut Vec<Item>, counters: &Counters) {
    if pending.is_empty() {
        return;
    }
    let batch: Vec<(&Lease, &Save)> = pending
        .iter()
        .map(|item| (&item.lease, &item.save))
        .collect();
    let mut result = group::GroupResult::default();
    let error = group::commit_into(pool, &batch, &mut result).await.err();
    let uncertain_shards: HashSet<i16> = if error.is_some() {
        let resolved: HashSet<_> = result
            .saved
            .iter()
            .chain(result.halted.iter())
            .chain(result.stale.iter())
            .chain(result.refresh.iter())
            .copied()
            .collect();
        pending
            .iter()
            .filter(|item| !resolved.contains(&item.lease.run_id))
            .map(|item| item.lease.shard)
            .collect()
    } else {
        HashSet::new()
    };
    let uncertain_saved = result
        .saved
        .iter()
        .filter(|run_id| {
            pending.iter().any(|item| {
                item.lease.run_id == **run_id && uncertain_shards.contains(&item.lease.shard)
            })
        })
        .count() as u64;
    let saved = result.saved.len() as u64;
    let refused =
        (result.halted.len() + result.stale.len() + result.refresh.len()) as u64 + uncertain_saved;
    if saved > 0 {
        counters.committed_batch(result.commits, saved);
    }
    if refused > 0 {
        counters.refused(refused);
    }
    let mut acknowledgements = Vec::new();
    let mut deferred_expiry = Vec::new();
    for item in pending.drain(..) {
        let receipt = if result.saved.contains(&item.lease.run_id) {
            if uncertain_shards.contains(&item.lease.shard) {
                Receipt::Stale
            } else {
                Receipt::Saved
            }
        } else if result.halted.contains(&item.lease.run_id) {
            Receipt::Halted
        } else if result.stale.contains(&item.lease.run_id) {
            Receipt::Stale
        } else if result.refresh.contains(&item.lease.run_id) {
            Receipt::Refresh
        } else {
            deferred_expiry.push(item.lease);
            let message = error.as_ref().map_or_else(
                || "writer commit outcome unknown".to_owned(),
                ToString::to_string,
            );
            let _ = item.reply.send(Err(sqlx::Error::Protocol(message)));
            continue;
        };
        if item.reply.send(Ok(receipt)).is_ok() {
            acknowledgements.push((item.lease, item.acknowledged));
        } else {
            deferred_expiry.push(item.lease);
        }
    }
    for (lease, acknowledged) in acknowledgements {
        if acknowledged.await.is_err() {
            deferred_expiry.push(lease);
        }
    }
    for lease in deferred_expiry {
        expire(pool, &lease).await;
    }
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
