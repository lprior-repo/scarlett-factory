use std::collections::HashMap;

use tokio::sync::watch;

use crate::observation::commit_queue::{
    CommitQueue, };

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct OpId(pub(crate) u64);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReflectionHandle(pub(crate) u64);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CommitWork {
    SetBufferingObservationFlag { record_id: String, flag: bool },
    Op(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ReflectionOwner {
    pub(crate) handle: ReflectionHandle,
    pub(crate) record_id: String,
    pub(crate) retired: bool,
}

#[derive(Debug, PartialEq)]
pub struct Snapshot {
    pub boundary: Option<f64>,
    pub boundary_owner: Option<OpId>,
    pub at_time_ms: Option<i64>,
    pub cycle_id: Option<String>,
    pub reflection_owner: Option<(String, bool)>,
    pub in_progress: bool,
    pub pending_chunk_write: bool,
}

#[derive(Default)]
pub struct BufferState {
    pub(crate) next_id: u64,
    pub(crate) in_flight: HashMap<String, OpId>,
    pub(crate) done: HashMap<OpId, watch::Sender<bool>>,
    pub(crate) pending_chunk_writes: HashMap<String, u64>,
    pub(crate) last_buffered_boundary: HashMap<String, f64>,
    pub(crate) observation_boundary_owners: HashMap<String, OpId>,
    pub(crate) last_buffered_at_ms: HashMap<String, i64>,
    pub(crate) reflection_cycle_ids: HashMap<String, String>,
    pub(crate) reflection_owners: HashMap<String, ReflectionOwner>,
    pub(crate) active_ops: HashMap<(String, String), usize>,
    pub(crate) commits: CommitQueue<CommitWork>,
}

impl BufferState {
    pub fn has_op(&self, key: &str) -> bool {
        self.in_flight.contains_key(key)
    }

    pub fn last_buffered_boundary(&self, key: &str) -> Option<f64> {
        self.last_buffered_boundary.get(key).copied()
    }

    pub fn snapshot(&self, key: &str) -> Snapshot {
        Snapshot {
            boundary: self.last_buffered_boundary(key),
            boundary_owner: self.observation_boundary_owners.get(key).copied(),
            at_time_ms: self.last_buffered_at_ms.get(key).copied(),
            cycle_id: self.reflection_cycle_ids.get(key).cloned(),
            reflection_owner: self
                .reflection_owners
                .get(key)
                .map(|owner| (owner.record_id.clone(), owner.retired)),
            in_progress: self.has_op(key),
            pending_chunk_write: self.pending_chunk_writes.contains_key(key),
        }
    }
}
