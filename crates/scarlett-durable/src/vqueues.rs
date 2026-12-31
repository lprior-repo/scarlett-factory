//! Virtual queues: per-key serialization domains with deficit round-robin
//! scheduling, ported from the Restate `vqueues` design.
//!
//! A *virtual queue* is the set of entries (invocations) that contend for one
//! key: an exclusive handler's entries for a given key run one at a time, a
//! shared handler's entries share the queue. Entries wait in the inbox until
//! their `run_at` arrives, then the DRR scheduler pops them into the run queue
//! for execution. A [`VQueueSet`] drives many [`VQueue`]s fairly, one quantum
//! at a time, round-robin over the eligible queues.
//!
//! The port is dependency-light: identities are SHA-256 hashes (as in the
//! original `generate_vqueue_id`), state lives in `BTreeMap`s, and time is a
//! virtual [`Duration`] passed into each decision.

use std::collections::BTreeMap;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// Separator byte used between fields of a [`VQueueId`] hash.
const SEP_CHAR: u8 = 0xFF;
const HASH_SEPARATOR: &[u8] = &[SEP_CHAR];
/// Shared handlers hash as `b"0"`, exclusive handlers as `b"1"`.
const SHARED_HANDLER: &[u8] = b"0";
const EXCLUSIVE_HANDLER: &[u8] = b"1";
/// Reserved type byte (always `0` for now).
const INTERNAL_VQUEUE_TY: &[u8] = &[SEP_CHAR, b'0', SEP_CHAR];

/// Errors reported by a [`VQueue`] or [`VQueueSet`].
#[derive(Debug, thiserror::Error)]
pub enum VQueueError {
    /// An entry with this key is already waiting or running.
    #[error("duplicate entry {0:?}")]
    DuplicateEntry(EntryKey),
    /// The inbox already holds `max_inbox` entries.
    #[error("inbox full for vqueue {0:?}")]
    InboxFull(VQueueId),
    /// No entry was popped (queue empty or head not yet eligible).
    #[error("queue empty")]
    EmptyQueue,
    /// No entry with this key exists.
    #[error("entry {0:?} not found")]
    EntryNotFound(EntryKey),
    /// Entry is not in the running state.
    #[error("entry {0:?} is not running")]
    NotRunning(EntryKey),
    /// Entry is not in the waiting state.
    #[error("entry {0:?} is not waiting")]
    NotWaiting(EntryKey),
    /// A [`VQueueId`] hash of the wrong length was supplied.
    #[error("bad vqueue id hash length: {0}")]
    BadIdLength(usize),
}

pub type Result<T> = std::result::Result<T, VQueueError>;

/// A limit key scopes a [`VQueue`] to a subset of a service's entries.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum LimitKey {
    None,
    L1(String),
    L2(String, String),
}

impl LimitKey {
    fn feed(&self, hasher: &mut Sha256) {
        match self {
            LimitKey::None => {
                hasher.update(0u32.to_le_bytes());
            }
            LimitKey::L1(l1) => {
                hasher.update((l1.len() as u32).to_le_bytes());
                hasher.update(l1.as_bytes());
            }
            LimitKey::L2(l1, l2) => {
                hasher.update(((l1.len() + l2.len()) as u32).to_le_bytes());
                hasher.update(l1.as_bytes());
                hasher.update(*b"/");
                hasher.update(l2.as_bytes());
            }
        }
    }
}

/// Identity of a virtual queue: a SHA-256 hash of the partition key, scope,
/// limit key, exclusivity, service name and key, namespaced by partition key.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct VQueueId {
    partition_key: u32,
    hash: Vec<u8>,
}

impl VQueueId {
    /// Build the [`VQueueId`] for a (partition, scope, limit key, exclusive,
    /// service, key) tuple, following the original hash template:
    /// `partition_key || ty || scope || limit_key || exclusive || service || key`.
    pub fn generate(
        partition_key: u32,
        scope: Option<&str>,
        limit_key: &LimitKey,
        exclusive: bool,
        service_name: &str,
        key: Option<&str>,
    ) -> Self {
        let mut hasher = Sha256::new();
        hasher.update(partition_key.to_le_bytes());
        hasher.update(INTERNAL_VQUEUE_TY);

        if let Some(scope) = scope {
            hasher.update((scope.len() as u32).to_le_bytes());
            hasher.update(scope.as_bytes());
        } else {
            hasher.update(0u32.to_le_bytes());
        }
        hasher.update(HASH_SEPARATOR);

        limit_key.feed(&mut hasher);
        hasher.update(HASH_SEPARATOR);

        if exclusive {
            hasher.update(EXCLUSIVE_HANDLER);
        } else {
            hasher.update(SHARED_HANDLER);
        }
        hasher.update(HASH_SEPARATOR);

        hasher.update(service_name.as_bytes());

        if let Some(key) = key {
            hasher.update(HASH_SEPARATOR);
            hasher.update(key.as_bytes());
        }

        Self { partition_key, hash: hasher.finalize().to_vec() }
    }

    /// Build a [`VQueueId`] from a raw 32-byte hash.
    pub fn from_hash(partition_key: u32, hash: Vec<u8>) -> Result<Self> {
        if hash.len() != 32 {
            return Err(VQueueError::BadIdLength(hash.len()));
        }
        Ok(Self { partition_key, hash })
    }

    pub fn partition_key(&self) -> u32 {
        self.partition_key
    }

    pub fn hash(&self) -> &[u8] {
        &self.hash
    }
}

/// Sequence number of an entry within its [`VQueue`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Seq(pub u64);

/// Globally unique entry identifier.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct EntryId(pub u64);

/// Key of an entry in a [`VQueue`]: ordered by vqueue, then sequence, then id.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct EntryKey {
    pub vqueue_id: VQueueId,
    pub seq: Seq,
    pub entry_id: EntryId,
}

impl EntryKey {
    pub fn new(vqueue_id: VQueueId, seq: Seq, entry_id: EntryId) -> Self {
        Self { vqueue_id, seq, entry_id }
    }
}

/// Where an entry lives: the waiting inbox, or the run queue awaiting a run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum EntryStage {
    Inbox,
    RunQueue,
}

/// Lifecycle state of an entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum EntryStatus {
    Waiting,
    Running,
    Done,
}

/// Target of an entry: a service handler, optionally keyed by a virtual
/// object key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EntryTarget {
    pub service: String,
    pub handler: String,
    pub key: Option<String>,
}

impl EntryTarget {
    pub fn new(service: impl Into<String>, handler: impl Into<String>) -> Self {
        Self { service: service.into(), handler: handler.into(), key: None }
    }

    pub fn keyed(
        service: impl Into<String>,
        handler: impl Into<String>,
        key: impl Into<String>,
    ) -> Self {
        Self { service: service.into(), handler: handler.into(), key: Some(key.into()) }
    }
}

/// One entry in a [`VQueue`]: an invocation waiting for its turn.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VQueueEntry {
    pub key: EntryKey,
    pub target: EntryTarget,
    /// Earliest time the entry may be popped; `None` means eligible now.
    pub run_at: Option<Duration>,
    pub stage: EntryStage,
    pub status: EntryStatus,
    pub payload: Vec<u8>,
}

impl VQueueEntry {
    pub fn new(key: EntryKey, target: EntryTarget) -> Self {
        Self {
            key,
            target,
            run_at: None,
            stage: EntryStage::Inbox,
            status: EntryStatus::Waiting,
            payload: Vec::new(),
        }
    }

    /// Entry eligible at `run_at` (virtual time since the queue epoch).
    pub fn scheduled(key: EntryKey, target: EntryTarget, run_at: Duration) -> Self {
        Self { run_at: Some(run_at), ..Self::new(key, target) }
    }

    /// True when the entry may be popped at virtual time `now`.
    pub fn is_eligible(&self, now: Duration) -> bool {
        self.status == EntryStatus::Waiting
            && self.stage == EntryStage::Inbox
            && self.run_at.map_or(true, |at| at <= now)
    }
}

/// Tuning knobs for a [`VQueue`].
#[derive(Debug, Clone, Copy)]
pub struct VQueueConfig {
    /// Deficit added to the queue's credit each DRR round.
    pub quantum: i32,
    /// Maximum entries kept in the inbox.
    pub max_inbox: usize,
    /// Maximum entries popped into the run queue at once.
    pub max_running: usize,
}

impl Default for VQueueConfig {
    fn default() -> Self {
        Self { quantum: 1, max_inbox: 24, max_running: usize::MAX }
    }
}

/// One scheduling decision for a [`VQueue`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VQueueDecision {
    /// Pop the head entry into the run queue.
    Run(VQueueEntry),
    /// Requeue a popped entry back into the inbox.
    Yield(VQueueEntry),
    /// The queue's deficit is spent; it needs more credit to be driven.
    NeedsCredit,
    /// No eligible entry (empty, or head not yet eligible).
    Empty,
}

/// A virtual queue: the entries contending for one key, driven by deficit
/// round-robin.
pub struct VQueue {
    id: VQueueId,
    entries: BTreeMap<EntryKey, VQueueEntry>,
    deficit: i32,
    config: VQueueConfig,
    next_seq: Seq,
}

impl VQueue {
    pub fn new(id: VQueueId) -> Self {
        Self::with_config(id, VQueueConfig::default())
    }

    pub fn with_config(id: VQueueId, config: VQueueConfig) -> Self {
        Self { id, entries: BTreeMap::new(), deficit: 0, config, next_seq: Seq(0) }
    }

    pub fn id(&self) -> &VQueueId {
        &self.id
    }

    pub fn num_waiting(&self) -> usize {
        self.entries.values().filter(|e| e.status == EntryStatus::Waiting).count()
    }

    pub fn num_running(&self) -> usize {
        self.entries.values().filter(|e| e.status == EntryStatus::Running).count()
    }

    /// True when the queue holds no entries at all.
    pub fn is_dormant(&self) -> bool {
        self.entries.is_empty()
    }

    /// The head entry: the smallest [`EntryKey`] still waiting in the inbox.
    pub fn head(&self) -> Option<&VQueueEntry> {
        self.entries.values().find(|e| e.status == EntryStatus::Waiting && e.stage == EntryStage::Inbox)
    }

    /// Enqueue a waiting entry. Returns its [`EntryKey`] on success.
    pub fn enqueue(&mut self, mut entry: VQueueEntry) -> Result<EntryKey> {
        entry.stage = EntryStage::Inbox;
        entry.status = EntryStatus::Waiting;
        let key = entry.key.clone();
        if self.entries.contains_key(&key) {
            return Err(VQueueError::DuplicateEntry(key));
        }
        if self.num_waiting() >= self.config.max_inbox {
            return Err(VQueueError::InboxFull(self.id.clone()));
        }
        self.entries.insert(key.clone(), entry);
        Ok(key)
    }

    /// Next DRR decision at virtual time `now`: top up the deficit to the
    /// quantum, then pop the head entry while credit lasts and it is eligible.
    pub fn next_decision(&mut self, now: Duration) -> VQueueDecision {
        if self.deficit < self.config.quantum {
            self.deficit += self.config.quantum;
        }
        let Some(head) = self.head() else {
            return VQueueDecision::Empty;
        };
        if !head.is_eligible(now) {
            return VQueueDecision::Empty;
        }
        if self.deficit < 1 {
            return VQueueDecision::NeedsCredit;
        }
        let key = head.key.clone();
        self.deficit -= 1;
        let entry = self.entries.get_mut(&key).expect("head exists");
        entry.stage = EntryStage::RunQueue;
        entry.status = EntryStatus::Running;
        VQueueDecision::Run(entry.clone())
    }

    /// Complete a running entry: mark it done and remove it from the queue.
    pub fn complete(&mut self, key: &EntryKey) -> Result<VQueueEntry> {
        let entry = self.entries.get_mut(key).ok_or_else(|| VQueueError::EntryNotFound(key.clone()))?;
        if entry.status != EntryStatus::Running {
            return Err(VQueueError::NotRunning(key.clone()));
        }
        entry.status = EntryStatus::Done;
        Ok(self.entries.remove(key).expect("entry exists"))
    }

    /// Yield a running entry back into the inbox, eligible at `run_at`.
    pub fn yield_entry(&mut self, key: &EntryKey, run_at: Option<Duration>) -> Result<VQueueEntry> {
        let entry = self.entries.get_mut(key).ok_or_else(|| VQueueError::EntryNotFound(key.clone()))?;
        if entry.status != EntryStatus::Running {
            return Err(VQueueError::NotRunning(key.clone()));
        }
        entry.stage = EntryStage::Inbox;
        entry.status = EntryStatus::Waiting;
        entry.run_at = run_at;
        Ok(entry.clone())
    }

    /// Assign the next sequence number for a new entry in this queue.
    pub fn next_seq(&mut self) -> Seq {
        let seq = self.next_seq;
        self.next_seq = Seq(seq.0 + 1);
        seq
    }
}

/// One scheduling decision for a [`VQueueSet`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VQueueSetDecision {
    /// Pop an entry from a queue into its run queue.
    Run { queue: VQueueId, entry: VQueueEntry },
    /// Requeue a popped entry back into its queue's inbox.
    Yield { queue: VQueueId, entry: VQueueEntry },
    /// No eligible queue.
    Empty,
}

/// A set of virtual queues driven fairly, round-robin over the eligible
/// queues, one DRR decision at a time.
pub struct VQueueSet {
    queues: BTreeMap<VQueueId, VQueue>,
    cursor: usize,
}

impl VQueueSet {
    pub fn new() -> Self {
        Self { queues: BTreeMap::new(), cursor: 0 }
    }

    /// Enqueue an entry into its queue, creating the queue on first use.
    pub fn enqueue(&mut self, entry: VQueueEntry) -> Result<EntryKey> {
        let queue_id = entry.key.vqueue_id.clone();
        self.queues.entry(queue_id.clone()).or_insert_with(|| VQueue::new(queue_id.clone()));
        self.queues.get_mut(&queue_id).expect("queue exists").enqueue(entry)
    }

    /// Next DRR decision at virtual time `now`: visit eligible queues in
    /// round-robin order and take the first queue that can pop.
    pub fn next_decision(&mut self, now: Duration) -> VQueueSetDecision {
        let ids: Vec<VQueueId> = self.queues.keys().cloned().collect();
        if ids.is_empty() {
            return VQueueSetDecision::Empty;
        }
        for offset in 0..ids.len() {
            let idx = (self.cursor + offset) % ids.len();
            let queue = self.queues.get_mut(&ids[idx]).expect("queue exists");
            let head = queue.head();
            if head.map_or(false, |e| e.is_eligible(now)) {
                let decision = queue.next_decision(now);
                self.cursor = idx;
                return match decision {
                    VQueueDecision::Run(entry) => VQueueSetDecision::Run { queue: ids[idx].clone(), entry },
                    VQueueDecision::Yield(entry) => VQueueSetDecision::Yield { queue: ids[idx].clone(), entry },
                    VQueueDecision::NeedsCredit | VQueueDecision::Empty => VQueueSetDecision::Empty,
                };
            }
        }
        VQueueSetDecision::Empty
    }

    /// Complete a running entry in its queue.
    pub fn complete(&mut self, key: &EntryKey) -> Result<VQueueEntry> {
        let queue = self.queues.get_mut(&key.vqueue_id).ok_or_else(|| VQueueError::EntryNotFound(key.clone()))?;
        queue.complete(key)
    }

    pub fn num_queues(&self) -> usize {
        self.queues.len()
    }
}

impl Default for VQueueSet {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests;
