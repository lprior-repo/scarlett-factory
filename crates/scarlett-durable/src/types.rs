//! Core durable types: identities, effects, and state.
//!
//! These are the foundational value types shared by the durable layer.
//! They are plain data with no I/O and no dependency on any store, so
//! every component that reads or writes durable state speaks the same
//! vocabulary.
//!
//! - [`PartitionId`] identifies a partition of the durable log.
//! - [`StateMachineId`] identifies one state machine incarnation.
//! - [`Effect`] is a deterministic side effect produced by applying a
//!   journal entry; effects are pure functions of state and entry.
//! - [`StateMachineState`] is the durable state of one state machine.
//! - [`PartitionState`] is the durable state of one partition: its
//!   leadership epoch, next log sequence number, and the state
//!   machines it hosts.

use std::collections::BTreeMap;
use std::fmt;
use std::str::FromStr;

/// Identifying a partition of the durable log.
///
/// A partition id is a small integer in the range `0..=65535`, so a
/// cluster addresses at most 65536 partitions. Ordering is numeric,
/// which matches lexicographic ordering of the raw id.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
#[repr(transparent)]
pub struct PartitionId(u16);

impl PartitionId {
    /// Create a partition id from a raw value. It is the caller's
    /// responsibility to ensure the value is within the valid range.
    pub const fn new_unchecked(v: u16) -> Self {
        Self(v)
    }

    /// The smallest valid partition id.
    pub const MIN: Self = Self(u16::MIN);
    /// The largest valid partition id.
    pub const MAX: Self = Self(u16::MAX);

    /// The raw numeric value of the partition id.
    pub const fn as_u16(self) -> u16 {
        self.0
    }

    /// The next partition id, saturating at [`PartitionId::MAX`].
    pub const fn next(self) -> Self {
        Self(if self.0 == u16::MAX {
            u16::MAX
        } else {
            self.0 + 1
        })
    }
}

impl fmt::Debug for PartitionId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl fmt::Display for PartitionId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl From<u16> for PartitionId {
    fn from(value: u16) -> Self {
        Self(value)
    }
}

impl From<PartitionId> for u16 {
    fn from(value: PartitionId) -> Self {
        value.0
    }
}

impl From<PartitionId> for u32 {
    fn from(value: PartitionId) -> Self {
        u32::from(value.0)
    }
}

impl From<PartitionId> for u64 {
    fn from(value: PartitionId) -> Self {
        u64::from(value.0)
    }
}

impl FromStr for PartitionId {
    type Err = std::num::ParseIntError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Ok(Self(s.parse::<u16>()?))
    }
}

/// Identifying the leader epoch of a partition.
///
/// An epoch is bumped every time leadership changes, so a higher epoch
/// always supersedes a lower one. [`LeaderEpoch::INVALID`] marks the
/// absence of an epoch (no leader observed yet); a freshly elected
/// leader starts at [`LeaderEpoch::INITIAL`].
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
#[repr(transparent)]
pub struct LeaderEpoch(u64);

impl LeaderEpoch {
    /// Sentinel for "no epoch known". Never a valid leader epoch.
    pub const INVALID: Self = Self(0);
    /// Epoch of the first leader of a partition.
    pub const INITIAL: Self = Self(1);

    /// Create a leader epoch from a raw value.
    pub const fn new_unchecked(v: u64) -> Self {
        Self(v)
    }

    /// The raw numeric value of the epoch.
    pub const fn as_u64(self) -> u64 {
        self.0
    }

    /// Whether this epoch identifies a real leader.
    pub const fn is_valid(self) -> bool {
        self.0 != Self::INVALID.0
    }

    /// The next epoch, saturating at `u64::MAX`.
    pub const fn next(self) -> Self {
        Self(self.0.saturating_add(1))
    }
}

impl fmt::Debug for LeaderEpoch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "e{}", self.0)
    }
}

impl fmt::Display for LeaderEpoch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "e{}", self.0)
    }
}

impl From<u64> for LeaderEpoch {
    fn from(value: u64) -> Self {
        Self(value)
    }
}

impl From<LeaderEpoch> for u64 {
    fn from(value: LeaderEpoch) -> Self {
        value.0
    }
}

impl FromStr for LeaderEpoch {
    type Err = std::num::ParseIntError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Ok(Self(s.parse::<u64>()?))
    }
}

/// Deterministic identity of a state machine: a partition key plus an
/// invocation id. Ordering is by partition key, then invocation id, so
/// ids sort deterministically and adjacent ids belong to the same
/// partition key.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct StateMachineId {
    pub partition_key: u64,
    pub invocation_id: u64,
}

impl StateMachineId {
    pub const fn new(partition_key: u64, invocation_id: u64) -> Self {
        Self {
            partition_key,
            invocation_id,
        }
    }
}

impl fmt::Display for StateMachineId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}", self.partition_key, self.invocation_id)
    }
}

/// Key of a durable state entry within a state machine's state table.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct StateKey(pub String);

impl StateKey {
    pub fn new(key: impl Into<String>) -> Self {
        Self(key.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for StateKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl From<&str> for StateKey {
    fn from(value: &str) -> Self {
        Self(value.to_string())
    }
}

impl From<String> for StateKey {
    fn from(value: String) -> Self {
        Self(value)
    }
}

/// Opaque bytes payload carried by state entries, commands and effects.
#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Bytes(pub Vec<u8>);

impl Bytes {
    pub fn from_slice(data: &[u8]) -> Self {
        Self(data.to_vec())
    }

    pub fn as_slice(&self) -> &[u8] {
        &self.0
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl From<Vec<u8>> for Bytes {
    fn from(value: Vec<u8>) -> Self {
        Self(value)
    }
}

impl From<&[u8]> for Bytes {
    fn from(value: &[u8]) -> Self {
        Self(value.to_vec())
    }
}

/// Logical time of the deterministic clock. Advanced once per applied
/// journal entry; timers and sleeps are scheduled against it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(transparent)]
pub struct LogicalTime(pub u64);

impl LogicalTime {
    pub const fn new(t: u64) -> Self {
        Self(t)
    }

    pub const fn as_u64(self) -> u64 {
        self.0
    }

    /// The next logical time, saturating at `u64::MAX`.
    pub const fn next(self) -> Self {
        Self(self.0.saturating_add(1))
    }
}

impl fmt::Display for LogicalTime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl From<u64> for LogicalTime {
    fn from(value: u64) -> Self {
        Self(value)
    }
}

impl From<LogicalTime> for u64 {
    fn from(value: LogicalTime) -> Self {
        value.0
    }
}

/// The deterministic effect produced when applying a journal entry.
///
/// Effects are pure functions of the durable state and the entry: they
/// describe what the outside world should do, and replaying the same
/// entry from the same state always yields the same effects. Effects
/// that observe state carry the observed value so a completion can be
/// reconstructed without re-reading the table.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Effect {
    /// Write `value` at `key` in the state table.
    WriteState { key: StateKey, value: Bytes },
    /// Delete `key` from the state table.
    DeleteState { key: StateKey },
    /// Remove every entry from the state table.
    ClearAllState,
    /// Read `key` from the state table; `value` is what was observed.
    ReadState { key: StateKey, value: Option<Bytes> },
    /// Schedule a timer to fire at `fire_at` with `payload`.
    ScheduleTimer {
        fire_at: LogicalTime,
        payload: Bytes,
    },
    /// Call the state machine `target` with `payload`.
    Call {
        target: StateMachineId,
        payload: Bytes,
    },
    /// Notify the state machine `target` with `payload`.
    Notify {
        target: StateMachineId,
        payload: Bytes,
    },
    /// Invoke the state machine `target` with `payload`.
    Invoke {
        target: StateMachineId,
        payload: Bytes,
    },
    /// Complete awakeable `awakeable_id` with `payload`.
    CompleteAwakeable { awakeable_id: u64, payload: Bytes },
    /// Complete promise `promise_id` with `payload`.
    CompletePromise { promise_id: u64, payload: Bytes },
    /// Send signal `signal` to the state machine `target`.
    SendSignal {
        target: StateMachineId,
        signal: String,
        payload: Bytes,
    },
    /// Emit `payload` as the invocation output.
    EmitOutput { payload: Bytes },
    /// Attach invocation `invocation_id` to this state machine.
    AttachInvocation { invocation_id: u64 },
    /// Read the output of invocation `invocation_id`; `value` is what
    /// was observed.
    GetInvocationOutput {
        invocation_id: u64,
        value: Option<Bytes>,
    },
}

/// The durable state of one state machine: the state table, the number
/// of journal entries applied so far, and the logical clock.
///
/// All maps are ordered so iteration and any serialization derived
/// from them are deterministic.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StateMachineState {
    pub id: StateMachineId,
    pub state_table: BTreeMap<StateKey, Bytes>,
    /// Index the next journal entry will be assigned.
    pub next_entry_index: u32,
    /// Logical clock, advanced once per applied entry.
    pub logical_clock: LogicalTime,
}

impl StateMachineState {
    /// Empty state for `id`: no entries, clock at zero.
    pub fn new(id: StateMachineId) -> Self {
        Self {
            id,
            state_table: BTreeMap::new(),
            next_entry_index: 0,
            logical_clock: LogicalTime(0),
        }
    }

    /// The value stored at `key`, if any.
    pub fn get(&self, key: &StateKey) -> Option<&Bytes> {
        self.state_table.get(key)
    }

    /// Store `value` at `key`, replacing any previous value.
    pub fn set(&mut self, key: StateKey, value: Bytes) {
        self.state_table.insert(key, value);
    }

    /// Remove `key` from the state table, returning the previous value.
    pub fn remove(&mut self, key: &StateKey) -> Option<Bytes> {
        self.state_table.remove(key)
    }

    /// Remove every entry from the state table.
    pub fn clear(&mut self) {
        self.state_table.clear();
    }

    /// Number of entries in the state table.
    pub fn len(&self) -> usize {
        self.state_table.len()
    }

    /// Whether the state table is empty.
    pub fn is_empty(&self) -> bool {
        self.state_table.is_empty()
    }
}

/// The durable state of one partition: its leadership epoch, the next
/// log sequence number to assign, and the state machines it hosts.
///
/// A partition with no leader yet carries [`LeaderEpoch::INVALID`];
/// replicas adopt a higher epoch only when it strictly increases.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PartitionState {
    pub id: PartitionId,
    pub leader_epoch: LeaderEpoch,
    /// Log sequence number the next record will receive.
    pub next_lsn: u64,
    /// State machines hosted by this partition, keyed by identity.
    pub state_machines: BTreeMap<StateMachineId, StateMachineState>,
}

impl PartitionState {
    /// Empty state for `id`: no leader, next LSN 0, no state machines.
    pub fn new(id: PartitionId) -> Self {
        Self {
            id,
            leader_epoch: LeaderEpoch::INVALID,
            next_lsn: 0,
            state_machines: BTreeMap::new(),
        }
    }

    /// The state of state machine `id`, if hosted by this partition.
    pub fn get_state_machine(&self, id: &StateMachineId) -> Option<&StateMachineState> {
        self.state_machines.get(id)
    }

    /// The mutable state of state machine `id`, if hosted.
    pub fn get_state_machine_mut(&mut self, id: &StateMachineId) -> Option<&mut StateMachineState> {
        self.state_machines.get_mut(id)
    }

    /// Host `state` under its own id, replacing any previous state.
    pub fn insert_state_machine(&mut self, state: StateMachineState) {
        self.state_machines.insert(state.id, state);
    }

    /// Remove the state machine `id` from this partition.
    pub fn remove_state_machine(&mut self, id: &StateMachineId) -> Option<StateMachineState> {
        self.state_machines.remove(id)
    }

    /// Number of state machines hosted by this partition.
    pub fn state_machine_count(&self) -> usize {
        self.state_machines.len()
    }

    /// Whether this partition hosts no state machines.
    pub fn is_empty(&self) -> bool {
        self.state_machines.is_empty()
    }
}

#[cfg(test)]
mod tests;
