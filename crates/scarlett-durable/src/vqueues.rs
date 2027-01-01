use std::collections::BTreeMap;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use thiserror::Error;

const SEP_CHAR: u8 = 0xFF;
const HASH_SEPARATOR: &[u8] = &[SEP_CHAR];
const SHARED_HANDLER: &[u8] = b"0";
const EXCLUSIVE_HANDLER: &[u8] = b"1";
const INTERNAL_VQUEUE_TY: &[u8] = &[SEP_CHAR, b'0', SEP_CHAR];

#[derive(Debug, Error)]
pub enum VQueueError {
    #[error("duplicate entry {0:?}")]
    DuplicateEntry(EntryKey),
    #[error("inbox full for vqueue {0:?}")]
    InboxFull(VQueueId),
    #[error("queue empty")]
    EmptyQueue,
    #[error("entry {0:?} not found")]
    EntryNotFound(EntryKey),
    #[error("entry {0:?} is not running")]
    NotRunning(EntryKey),
    #[error("entry {0:?} is not waiting")]
    NotWaiting(EntryKey),
    #[error("bad vqueue id hash length: {0}")]
    BadIdLength(usize),
}

pub type Result<T> = std::result::Result<T, VQueueError>;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum LimitKey {
    None,
    L1(String),
    L2(String, String),
}

fn len_u32(n: usize) -> u32 {
    let Ok(v) = u32::try_from(n) else {
        panic!("length exceeds u32::MAX");
    };
    v
}

impl LimitKey {
    fn feed(&self, hasher: &mut Sha256) {
        match self {
            LimitKey::None => {
                hasher.update(0u32.to_le_bytes());
            }
            LimitKey::L1(l1) => {
                hasher.update(len_u32(l1.len()).to_le_bytes());
                hasher.update(l1.as_bytes());
            }
            LimitKey::L2(l1, l2) => {
                hasher.update(len_u32(l1.len() + l2.len()).to_le_bytes());
                hasher.update(l1.as_bytes());
                hasher.update(*b"/");
                hasher.update(l2.as_bytes());
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct VQueueId {
    partition_key: u32,
    hash: Vec<u8>,
}

pub struct VQueueKey<'a> {
    pub partition_key: u32,
    pub scope: Option<&'a str>,
    pub limit_key: &'a LimitKey,
    pub exclusive: bool,
    pub service_name: &'a str,
    pub key: Option<&'a str>,
}

impl VQueueId {
    pub fn generate(spec: VQueueKey<'_>) -> Self {
        let VQueueKey {
            partition_key,
            scope,
            limit_key,
            exclusive,
            service_name,
            key,
        } = spec;
        let mut hasher = Sha256::new();
        hasher.update(partition_key.to_le_bytes());
        hasher.update(INTERNAL_VQUEUE_TY);
        if let Some(scope) = scope {
            hasher.update(len_u32(scope.len()).to_le_bytes());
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
        Self {
            partition_key,
            hash: hasher.finalize().to_vec(),
        }
    }

    pub fn from_hash(partition_key: u32, hash: Vec<u8>) -> Result<Self> {
        if hash.len() != 32 {
            return Err(VQueueError::BadIdLength(hash.len()));
        }
        Ok(Self {
            partition_key,
            hash,
        })
    }

    pub fn partition_key(&self) -> u32 {
        self.partition_key
    }

    pub fn hash(&self) -> &[u8] {
        &self.hash
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Seq(pub u64);

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct EntryId(pub u64);

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct EntryKey {
    pub vqueue_id: VQueueId,
    pub seq: Seq,
    pub entry_id: EntryId,
}

impl EntryKey {
    pub fn new(vqueue_id: VQueueId, seq: Seq, entry_id: EntryId) -> Self {
        Self {
            vqueue_id,
            seq,
            entry_id,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum EntryStage {
    Inbox,
    RunQueue,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum EntryStatus {
    Waiting,
    Running,
    Done,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EntryTarget {
    pub service: String,
    pub handler: String,
    pub key: Option<String>,
}

impl EntryTarget {
    pub fn new(service: impl Into<String>, handler: impl Into<String>) -> Self {
        Self {
            service: service.into(),
            handler: handler.into(),
            key: None,
        }
    }

    pub fn keyed(
        service: impl Into<String>,
        handler: impl Into<String>,
        key: impl Into<String>,
    ) -> Self {
        Self {
            service: service.into(),
            handler: handler.into(),
            key: Some(key.into()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VQueueEntry {
    pub key: EntryKey,
    pub target: EntryTarget,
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

    pub fn scheduled(key: EntryKey, target: EntryTarget, run_at: Duration) -> Self {
        Self {
            run_at: Some(run_at),
            ..Self::new(key, target)
        }
    }

    pub fn is_eligible(&self, now: Duration) -> bool {
        self.status == EntryStatus::Waiting
            && self.stage == EntryStage::Inbox
            && self.run_at.is_none_or(|at| at <= now)
    }
}

#[derive(Debug, Clone, Copy)]
pub struct VQueueConfig {
    pub quantum: i32,
    pub max_inbox: usize,
    pub max_running: usize,
}

impl Default for VQueueConfig {
    fn default() -> Self {
        Self {
            quantum: 1,
            max_inbox: 24,
            max_running: usize::MAX,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VQueueDecision {
    Run(VQueueEntry),
    Yield(VQueueEntry),
    NeedsCredit,
    Empty,
}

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
        Self {
            id,
            entries: BTreeMap::new(),
            deficit: 0,
            config,
            next_seq: Seq(0),
        }
    }

    fn assert_keys_match_id(&self) {
        for key in self.entries.keys() {
            assert!(key.vqueue_id == self.id);
        }
    }

    fn assert_counts_bounded(&self) {
        assert!(self.num_waiting() + self.num_running() == self.entries.len());
        assert!(self.num_waiting() <= self.config.max_inbox);
    }

    fn assert_head_is_min(&self) {
        let Some(head) = self.head() else {
            return;
        };
        for entry in self.entries.values() {
            if entry.status == EntryStatus::Waiting && entry.stage == EntryStage::Inbox {
                assert!(head.key <= entry.key);
            }
        }
    }

    fn assert_invariants(&self) {
        self.assert_keys_match_id();
        self.assert_counts_bounded();
        self.assert_head_is_min();
    }

    pub fn id(&self) -> &VQueueId {
        &self.id
    }

    pub fn num_waiting(&self) -> usize {
        self.entries
            .values()
            .filter(|e| e.status == EntryStatus::Waiting)
            .count()
    }

    pub fn num_running(&self) -> usize {
        self.entries
            .values()
            .filter(|e| e.status == EntryStatus::Running)
            .count()
    }

    pub fn is_dormant(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn head(&self) -> Option<&VQueueEntry> {
        self.entries
            .values()
            .find(|e| e.status == EntryStatus::Waiting && e.stage == EntryStage::Inbox)
    }

    pub fn enqueue(&mut self, mut entry: VQueueEntry) -> Result<EntryKey> {
        self.assert_invariants();
        let len = self.entries.len();
        let waiting = self.num_waiting();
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
        assert!(len.checked_add(1) == Some(self.entries.len()));
        assert!(waiting.checked_add(1) == Some(self.num_waiting()));
        self.assert_invariants();
        Ok(key)
    }

    pub fn next_decision(&mut self, now: Duration) -> VQueueDecision {
        self.assert_invariants();
        let len = self.entries.len();
        let waiting = self.num_waiting();
        let running = self.num_running();
        if self.deficit < self.config.quantum {
            self.deficit = self.deficit.saturating_add(self.config.quantum);
        }
        let Some(head) = self.head() else {
            assert!(self.entries.len() == len);
            assert!(self.num_waiting() == waiting);
            assert!(self.num_running() == running);
            self.assert_invariants();
            return VQueueDecision::Empty;
        };
        if !head.is_eligible(now) {
            assert!(self.entries.len() == len);
            assert!(self.num_waiting() == waiting);
            assert!(self.num_running() == running);
            self.assert_invariants();
            return VQueueDecision::Empty;
        }
        if self.deficit < 1 {
            assert!(self.entries.len() == len);
            assert!(self.num_waiting() == waiting);
            assert!(self.num_running() == running);
            self.assert_invariants();
            return VQueueDecision::NeedsCredit;
        }
        let key = head.key.clone();
        let new_deficit = self.deficit.saturating_sub(1);
        assert!(new_deficit == self.deficit - 1);
        self.deficit = new_deficit;
        let Some(entry) = self.entries.get_mut(&key) else {
            unreachable!("eligible head entry disappeared");
        };
        entry.stage = EntryStage::RunQueue;
        entry.status = EntryStatus::Running;
        let entry = entry.clone();
        assert!(self.num_waiting().checked_add(1) == Some(waiting));
        assert!(running.checked_add(1) == Some(self.num_running()));
        assert!(self.entries.len() == len);
        self.assert_invariants();
        VQueueDecision::Run(entry)
    }

    pub fn complete(&mut self, key: &EntryKey) -> Result<VQueueEntry> {
        self.assert_invariants();
        let len = self.entries.len();
        let waiting = self.num_waiting();
        let running = self.num_running();
        let Some(entry) = self.entries.get_mut(key) else {
            return Err(VQueueError::EntryNotFound(key.clone()));
        };
        if entry.status != EntryStatus::Running {
            return Err(VQueueError::NotRunning(key.clone()));
        }
        entry.status = EntryStatus::Done;
        let Some(entry) = self.entries.remove(key) else {
            unreachable!("running entry disappeared before removal");
        };
        assert!(&entry.key == key);
        assert!(entry.status == EntryStatus::Done);
        assert!(entry.key.vqueue_id == self.id);
        assert!(self.entries.len().checked_add(1) == Some(len));
        assert!(self.num_waiting() == waiting);
        assert!(self.num_running().checked_add(1) == Some(running));
        self.assert_invariants();
        Ok(entry)
    }

    pub fn yield_entry(&mut self, key: &EntryKey, run_at: Option<Duration>) -> Result<VQueueEntry> {
        self.assert_invariants();
        let len = self.entries.len();
        let waiting = self.num_waiting();
        let running = self.num_running();
        let Some(entry) = self.entries.get_mut(key) else {
            return Err(VQueueError::EntryNotFound(key.clone()));
        };
        if entry.status != EntryStatus::Running {
            return Err(VQueueError::NotRunning(key.clone()));
        }
        entry.stage = EntryStage::Inbox;
        entry.status = EntryStatus::Waiting;
        entry.run_at = run_at;
        let entry = entry.clone();
        assert!(&entry.key == key);
        assert!(entry.stage == EntryStage::Inbox);
        assert!(entry.status == EntryStatus::Waiting);
        assert!(entry.run_at == run_at);
        assert!(self.entries.len() == len);
        assert!(waiting.checked_add(1) == Some(self.num_waiting()));
        assert!(self.num_running().checked_add(1) == Some(running));
        self.assert_invariants();
        Ok(entry)
    }

    pub fn next_seq(&mut self) -> Seq {
        let seq = self.next_seq;
        let next = Seq(seq.0.saturating_add(1));
        assert!(next.0 == seq.0 + 1);
        self.next_seq = next;
        seq
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VQueueSetDecision {
    Run { queue: VQueueId, entry: VQueueEntry },
    Yield { queue: VQueueId, entry: VQueueEntry },
    Empty,
}

pub struct VQueueSet {
    queues: BTreeMap<VQueueId, VQueue>,
    cursor: usize,
}

impl VQueueSet {
    pub fn new() -> Self {
        Self {
            queues: BTreeMap::new(),
            cursor: 0,
        }
    }

    fn assert_invariants(&self) {
        for queue in self.queues.values() {
            queue.assert_invariants();
        }
    }

    pub fn enqueue(&mut self, entry: VQueueEntry) -> Result<EntryKey> {
        self.assert_invariants();
        let queue_id = entry.key.vqueue_id.clone();
        let queue_count = self.queues.len();
        let total_len = self
            .queues
            .values()
            .map(|queue| queue.entries.len())
            .sum::<usize>();
        let queue_len = self.queues.get(&queue_id).map(|queue| queue.entries.len());
        self.queues
            .entry(queue_id.clone())
            .or_insert_with(|| VQueue::new(queue_id.clone()));
        let Some(queue) = self.queues.get_mut(&queue_id) else {
            unreachable!("newly inserted queue disappeared");
        };
        let result = queue.enqueue(entry);
        let new_total_len = self
            .queues
            .values()
            .map(|queue| queue.entries.len())
            .sum::<usize>();
        match &result {
            Ok(key) => {
                assert!(key.vqueue_id == queue_id);
                assert!(total_len.checked_add(1) == Some(new_total_len));
                if let Some(len) = queue_len {
                    assert!(self.queues.len() == queue_count);
                    assert!(
                        self.queues
                            .get(&queue_id)
                            .map(|queue| queue.entries.len())
                            .and_then(|len| len.checked_sub(1))
                            == Some(len)
                    );
                } else {
                    assert!(queue_count.checked_add(1) == Some(self.queues.len()));
                    assert!(self.queues.get(&queue_id).map(|queue| queue.entries.len()) == Some(1));
                }
            }
            Err(_) => {
                assert!(new_total_len == total_len);
                if let Some(len) = queue_len {
                    assert!(
                        self.queues.get(&queue_id).map(|queue| queue.entries.len()) == Some(len)
                    );
                }
            }
        }
        self.assert_invariants();
        result
    }

    pub fn next_decision(&mut self, now: Duration) -> VQueueSetDecision {
        self.assert_invariants();
        let lengths: Vec<usize> = self
            .queues
            .values()
            .map(|queue| queue.entries.len())
            .collect();
        let n = self.queues.len();
        if n == 0 {
            return VQueueSetDecision::Empty;
        }
        let mut idx = self.cursor % n;
        let mut found: Option<(VQueueId, VQueueDecision)> = None;
        for _ in 0..n {
            let Some(id) = self.queues.keys().nth(idx).cloned() else {
                unreachable!("queue index exceeded queue count");
            };
            let Some(queue) = self.queues.get_mut(&id) else {
                unreachable!("queue key disappeared during iteration");
            };
            if queue.head().is_some_and(|e| e.is_eligible(now)) {
                let decision = queue.next_decision(now);
                self.cursor = idx;
                found = Some((id, decision));
                break;
            }
            idx = (idx + 1) % n;
        }
        let Some((id, decision)) = found else {
            assert!(
                self.queues
                    .values()
                    .map(|queue| queue.entries.len())
                    .eq(lengths.iter().copied())
            );
            self.assert_invariants();
            return VQueueSetDecision::Empty;
        };
        match decision {
            VQueueDecision::Run(entry) => {
                assert!(id == entry.key.vqueue_id);
                assert!(self.queues.get(&id).is_some_and(|queue| {
                    queue
                        .entries
                        .get(&entry.key)
                        .is_some_and(|stored| stored.key == entry.key)
                }));
                VQueueSetDecision::Run { queue: id, entry }
            }
            VQueueDecision::Yield(entry) => {
                assert!(id == entry.key.vqueue_id);
                assert!(self.queues.get(&id).is_some_and(|queue| {
                    queue
                        .entries
                        .get(&entry.key)
                        .is_some_and(|stored| stored.key == entry.key)
                }));
                VQueueSetDecision::Yield { queue: id, entry }
            }
            VQueueDecision::NeedsCredit | VQueueDecision::Empty => VQueueSetDecision::Empty,
        }
    }

    pub fn complete(&mut self, key: &EntryKey) -> Result<VQueueEntry> {
        self.assert_invariants();
        let total_len = self
            .queues
            .values()
            .map(|queue| queue.entries.len())
            .sum::<usize>();
        let queue_len = self
            .queues
            .get(&key.vqueue_id)
            .map(|queue| queue.entries.len());
        let Some(queue) = self.queues.get_mut(&key.vqueue_id) else {
            return Err(VQueueError::EntryNotFound(key.clone()));
        };
        let result = queue.complete(key);
        let new_total_len = self
            .queues
            .values()
            .map(|queue| queue.entries.len())
            .sum::<usize>();
        match &result {
            Ok(entry) => {
                assert!(&entry.key == key);
                assert!(entry.status == EntryStatus::Done);
                assert!(total_len.checked_sub(1) == Some(new_total_len));
                if let Some(len) = queue_len {
                    assert!(
                        self.queues
                            .get(&key.vqueue_id)
                            .map(|queue| queue.entries.len())
                            .and_then(|len| len.checked_add(1))
                            == Some(len)
                    );
                }
            }
            Err(_) => {
                assert!(new_total_len == total_len);
                if let Some(len) = queue_len {
                    assert!(
                        self.queues
                            .get(&key.vqueue_id)
                            .map(|queue| queue.entries.len())
                            == Some(len)
                    );
                }
            }
        }
        self.assert_invariants();
        result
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
