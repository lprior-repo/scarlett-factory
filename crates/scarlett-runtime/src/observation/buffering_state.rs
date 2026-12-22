use std::collections::HashMap;
use std::future::Future;
use std::sync::{Mutex, MutexGuard, PoisonError};

use tokio::sync::watch;

use crate::observation::commit_queue::{
    AbortSignal, CommitQueue, Enqueued, Held, Priority, Rejected, Started,
};

pub const BUFFERING_OBSERVATION_OP: &str = "bufferingObservation";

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

pub fn om_lock_key(scope: &str, thread_id: Option<&str>, resource_id: Option<&str>) -> String {
    match resource_id.filter(|r| !r.is_empty()) {
        Some(resource) if scope == "resource" => format!("resource:{resource}"),
        _ => format!("thread:{}", thread_id.unwrap_or("unknown")),
    }
}

pub fn observation_buffer_key(lock_key: &str) -> String {
    format!("obs:{lock_key}")
}

pub fn reflection_buffer_key(lock_key: &str) -> String {
    format!("refl:{lock_key}")
}

pub fn lock_state(state: &Mutex<BufferState>) -> MutexGuard<'_, BufferState> {
    state.lock().unwrap_or_else(PoisonError::into_inner)
}

impl BufferState {
    pub(crate) fn fresh_id(&mut self) -> u64 {
        self.next_id += 1;
        self.next_id
    }

    pub fn start_op(&mut self, key: &str) -> OpId {
        let id = OpId(self.fresh_id());
        let (done, _) = watch::channel(false);
        self.done.insert(id, done);
        self.in_flight.insert(key.to_owned(), id);
        id
    }

    pub fn finish_op(&mut self, key: &str, id: OpId) {
        if let Some(done) = self.done.remove(&id) {
            done.send_replace(true);
        }
        if self.in_flight.get(key) == Some(&id) {
            self.in_flight.remove(key);
        }
    }

    pub fn has_op(&self, key: &str) -> bool {
        self.in_flight.contains_key(key)
    }

    pub fn enqueue_commit(
        &mut self,
        key: &str,
        priority: Priority,
        work: CommitWork,
        held: &Held,
        signal: Option<&AbortSignal>,
    ) -> Result<Enqueued<CommitWork>, Rejected> {
        self.commits.enqueue(key, priority, work, held, signal)
    }

    pub fn abort_commit(&mut self, key: &str, token: u64) -> bool {
        self.commits.abort_queued(key, token)
    }

    pub fn advance_commit_clock(&mut self, ms: u64) -> Vec<Started<CommitWork>> {
        self.commits.advance(ms)
    }

    pub fn finish_commit(&mut self, key: &str, token: u64) -> Option<Started<CommitWork>> {
        self.commits.finish(key, token)
    }

    pub(crate) fn op_done(&self, key: &str) -> Option<watch::Receiver<bool>> {
        let id = self.in_flight.get(key)?;
        self.done.get(id).map(watch::Sender::subscribe)
    }

    pub fn last_buffered_boundary(&self, key: &str) -> Option<f64> {
        self.last_buffered_boundary.get(key).copied()
    }

    pub fn set_observation_boundary(&mut self, key: &str, tokens: f64, owner: Option<OpId>) {
        self.last_buffered_boundary.insert(key.to_owned(), tokens);
        match owner {
            Some(op) => self.observation_boundary_owners.insert(key.to_owned(), op),
            None => self.observation_boundary_owners.remove(key),
        };
    }

    pub fn owns_observation_boundary(&self, key: &str, owner: OpId) -> bool {
        self.observation_boundary_owners.get(key) == Some(&owner)
    }

    pub fn set_buffered_at_ms(&mut self, key: &str, ms: i64) {
        self.last_buffered_at_ms.insert(key.to_owned(), ms);
    }

    pub fn set_reflection_cycle_id(&mut self, key: &str, cycle_id: &str) {
        self.reflection_cycle_ids
            .insert(key.to_owned(), cycle_id.to_owned());
    }

    pub fn start_reflection_buffer(
        &mut self,
        key: &str,
        tokens: f64,
        record_id: &str,
    ) -> ReflectionHandle {
        let handle = ReflectionHandle(self.fresh_id());
        self.last_buffered_boundary.insert(key.to_owned(), tokens);
        self.reflection_owners.insert(
            key.to_owned(),
            ReflectionOwner {
                handle,
                record_id: record_id.to_owned(),
                retired: false,
            },
        );
        handle
    }

    pub fn clear_reflection_buffer(&mut self, key: &str) {
        self.last_buffered_boundary.remove(key);
        self.reflection_cycle_ids.remove(key);
        self.reflection_owners.remove(key);
    }

    pub fn retire_reflection_buffer(&mut self, key: &str, record_id: &str) {
        match self.reflection_owners.get_mut(key) {
            Some(owner) if owner.record_id != record_id => return,
            Some(owner) if self.in_flight.contains_key(key) => {
                owner.retired = true;
                return;
            }
            _ => {}
        }
        self.clear_reflection_buffer(key);
    }

    pub fn consume_reflection_buffer(&mut self, key: &str, record_id: &str) -> Option<String> {
        if self
            .reflection_owners
            .get(key)
            .is_some_and(|owner| owner.record_id != record_id)
        {
            return None;
        }
        let cycle_id = self.reflection_cycle_ids.get(key).cloned();
        if self.in_flight.contains_key(key)
            && let Some(owner) = self.reflection_owners.get_mut(key)
        {
            owner.retired = true;
            return cycle_id;
        }
        self.clear_reflection_buffer(key);
        cycle_id
    }

    pub fn finish_reflection_buffer(&mut self, key: &str, handle: ReflectionHandle) {
        let retired = self
            .reflection_owners
            .get(key)
            .is_some_and(|owner| owner.handle == handle && owner.retired);
        if retired {
            self.clear_reflection_buffer(key);
        }
    }

    pub fn track_chunk_write(&mut self, key: &str) -> u64 {
        let token = self.fresh_id();
        self.pending_chunk_writes.insert(key.to_owned(), token);
        token
    }

    pub fn release_chunk_write(&mut self, key: &str, token: u64) {
        if self.pending_chunk_writes.get(key) == Some(&token) {
            self.pending_chunk_writes.remove(key);
        }
    }

    pub fn cleanup_static_maps(&mut self, lock_key: &str, activated: bool) {
        let obs = observation_buffer_key(lock_key);
        let refl = reflection_buffer_key(lock_key);
        if activated {
            self.last_buffered_boundary.remove(&obs);
            self.observation_boundary_owners.remove(&obs);
            self.last_buffered_at_ms.remove(&obs);
            return;
        }
        self.last_buffered_at_ms.remove(&obs);
        self.last_buffered_boundary.remove(&obs);
        self.observation_boundary_owners.remove(&obs);
        self.last_buffered_boundary.remove(&refl);
        self.in_flight.remove(&obs);
        self.in_flight.remove(&refl);
        self.reflection_cycle_ids.remove(&refl);
        self.reflection_owners.remove(&refl);
    }

    pub fn register_op(&mut self, record_id: &str, op: &str) {
        *self
            .active_ops
            .entry((record_id.to_owned(), op.to_owned()))
            .or_insert(0) += 1;
    }

    pub fn unregister_op(&mut self, record_id: &str, op: &str) {
        let key = (record_id.to_owned(), op.to_owned());
        match self.active_ops.get(&key).copied() {
            Some(count) if count > 1 => {
                self.active_ops.insert(key, count - 1);
            }
            Some(_) => {
                self.active_ops.remove(&key);
            }
            None => {}
        }
    }

    pub fn is_op_active(&self, record_id: &str, op: &str) -> bool {
        self.active_ops
            .contains_key(&(record_id.to_owned(), op.to_owned()))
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

pub fn is_async_observation_enabled(buffer_tokens: Option<f64>) -> bool {
    matches!(buffer_tokens, Some(b) if b > 0.0)
}

pub fn is_async_reflection_enabled(buffer_activation: Option<f64>) -> bool {
    matches!(buffer_activation, Some(a) if a > 0.0)
}

pub async fn reconcile_reflection_buffer_head<F, Fut>(
    state: &Mutex<BufferState>,
    key: &str,
    head_id: &str,
    read_live_head: F,
) -> bool
where
    F: FnOnce() -> Fut,
    Fut: Future<Output = Option<String>>,
{
    let (handle, owner_record) = match lock_state(state).reflection_owners.get(key) {
        Some(owner) if owner.record_id != head_id => (owner.handle, owner.record_id.clone()),
        _ => return false,
    };
    let live = read_live_head().await;
    let mut s = lock_state(state);
    let still_owner = s
        .reflection_owners
        .get(key)
        .is_some_and(|o| o.handle == handle);
    if !still_owner || live.as_deref() == Some(owner_record.as_str()) {
        return true;
    }
    if s.in_flight.contains_key(key) {
        if let Some(owner) = s.reflection_owners.get_mut(key) {
            owner.retired = true;
        }
    } else {
        s.clear_reflection_buffer(key);
    }
    true
}

pub async fn await_buffering(
    state: &Mutex<BufferState>,
    lock_key: &str,
    timeout: std::time::Duration,
) {
    let waiters: Vec<watch::Receiver<bool>> = {
        let s = lock_state(state);
        [
            observation_buffer_key(lock_key),
            reflection_buffer_key(lock_key),
        ]
        .iter()
        .filter_map(|key| s.op_done(key))
        .collect()
    };
    let _ = tokio::time::timeout(timeout, async {
        for mut done in waiters {
            let _ = done.wait_for(|settled| *settled).await;
        }
    })
    .await;
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ObservationRecord<'a> {
    pub id: &'a str,
    pub is_buffering_observation: bool,
    pub last_buffered_at_tokens: Option<f64>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct TriggerOutcome {
    pub trigger: bool,
    pub flag_write: Option<Enqueued<CommitWork>>,
}

pub fn decide_observation_trigger(
    state: &mut BufferState,
    lock_key: &str,
    storage: bool,
    buffer_tokens: Option<f64>,
    message_tokens_threshold: Option<f64>,
    current_tokens: f64,
    record: ObservationRecord<'_>,
) -> Result<TriggerOutcome, Rejected> {
    if !is_async_observation_enabled(buffer_tokens) {
        return Ok(TriggerOutcome {
            trigger: false,
            flag_write: None,
        });
    }
    let mut flag_write = None;
    if record.is_buffering_observation {
        if state.is_op_active(record.id, BUFFERING_OBSERVATION_OP) {
            return Ok(TriggerOutcome {
                trigger: false,
                flag_write: None,
            });
        }
        if storage {
            flag_write = Some(state.enqueue_commit(
                lock_key,
                Priority::Normal,
                CommitWork::SetBufferingObservationFlag {
                    record_id: record.id.to_owned(),
                    flag: false,
                },
                &Held::default(),
                None,
            )?);
        }
    }
    let key = observation_buffer_key(lock_key);
    let input = crate::memory::om::buffering::TriggerInput {
        current_tokens,
        buffer_tokens,
        message_tokens_threshold,
        db_boundary_tokens: record.last_buffered_at_tokens.unwrap_or(0.0),
        mem_boundary_tokens: state.last_buffered_boundary(&key).unwrap_or(0.0),
        in_flight: state.has_op(&key),
    };
    Ok(TriggerOutcome {
        trigger: crate::memory::om::buffering::should_trigger_async_observation(input),
        flag_write,
    })
}
