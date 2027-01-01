use std::collections::BTreeMap;
use std::fmt;
use std::str::FromStr;

const _: () = assert!(std::mem::size_of::<PartitionId>() == 2);
const _: () = assert!(std::mem::size_of::<LeaderEpoch>() == 8);
const _: () = assert!(std::mem::size_of::<LogicalTime>() == 8);
const _: () = assert!(std::mem::size_of::<StateMachineId>() == 16);
const _: () = assert!(std::mem::size_of::<Effect>() >= 32);

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
#[repr(transparent)]
pub struct PartitionId(u16);

impl PartitionId {
    pub const fn new_unchecked(v: u16) -> Self {
        Self(v)
    }

    pub const MIN: Self = Self(u16::MIN);
    pub const MAX: Self = Self(u16::MAX);

    pub const fn as_u16(self) -> u16 {
        self.0
    }

    pub const fn next(self) -> Self {
        if self.0 == u16::MAX {
            Self(u16::MAX)
        } else {
            assert!(self.0 < u16::MAX);
            assert!(self.0 + 1 > self.0);
            Self(self.0 + 1)
        }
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
        let v: u16 = s.parse()?;
        Ok(Self(v))
    }
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
#[repr(transparent)]
pub struct LeaderEpoch(u64);

impl LeaderEpoch {
    pub const INVALID: Self = Self(0);
    pub const INITIAL: Self = Self(1);

    pub const fn new_unchecked(v: u64) -> Self {
        Self(v)
    }

    pub const fn as_u64(self) -> u64 {
        self.0
    }

    pub const fn is_valid(self) -> bool {
        self.0 != Self::INVALID.0
    }

    pub const fn next(self) -> Self {
        if self.0 == u64::MAX {
            Self(u64::MAX)
        } else {
            assert!(self.0 < u64::MAX);
            assert!(self.0 + 1 > self.0);
            Self(self.0 + 1)
        }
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
        let v: u64 = s.parse()?;
        Ok(Self(v))
    }
}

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

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct StateKey(pub String);

impl StateKey {
    pub fn new(key: impl Into<String>) -> Self {
        let s: String = key.into();
        assert!(s.len() <= 1_048_576);
        Self(s)
    }

    pub fn as_str(&self) -> &str {
        assert!(self.0.len() <= 1_048_576);
        &self.0
    }
}

impl fmt::Display for StateKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        assert!(self.0.len() <= 1_048_576);
        f.write_str(&self.0)
    }
}

impl From<&str> for StateKey {
    fn from(value: &str) -> Self {
        assert!(value.len() <= 1_048_576);
        Self(value.to_string())
    }
}

impl From<String> for StateKey {
    fn from(value: String) -> Self {
        assert!(value.len() <= 1_048_576);
        Self(value)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Bytes(pub Vec<u8>);

impl Bytes {
    pub fn from_slice(data: &[u8]) -> Self {
        assert!(data.len() <= 1_048_576);
        Self(data.to_vec())
    }

    pub fn as_slice(&self) -> &[u8] {
        assert!(self.0.len() <= 1_048_576);
        &self.0
    }

    pub fn len(&self) -> usize {
        assert!(self.0.len() <= 1_048_576);
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        assert!(self.0.len() <= 1_048_576);
        self.0.is_empty()
    }
}

impl From<Vec<u8>> for Bytes {
    fn from(value: Vec<u8>) -> Self {
        assert!(value.len() <= 1_048_576);
        Self(value)
    }
}

impl From<&[u8]> for Bytes {
    fn from(value: &[u8]) -> Self {
        assert!(value.len() <= 1_048_576);
        Self(value.to_vec())
    }
}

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

    pub const fn next(self) -> Self {
        if self.0 == u64::MAX {
            Self(u64::MAX)
        } else {
            assert!(self.0 < u64::MAX);
            assert!(self.0 + 1 > self.0);
            Self(self.0 + 1)
        }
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

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Effect {
    WriteState {
        key: StateKey,
        value: Bytes,
    },
    DeleteState {
        key: StateKey,
    },
    ClearAllState,
    ReadState {
        key: StateKey,
        value: Option<Bytes>,
    },
    ScheduleTimer {
        fire_at: LogicalTime,
        payload: Bytes,
    },
    Call {
        target: StateMachineId,
        payload: Bytes,
    },
    Notify {
        target: StateMachineId,
        payload: Bytes,
    },
    Invoke {
        target: StateMachineId,
        payload: Bytes,
    },
    CompleteAwakeable {
        awakeable_id: u64,
        payload: Bytes,
    },
    CompletePromise {
        promise_id: u64,
        payload: Bytes,
    },
    SendSignal {
        target: StateMachineId,
        signal: String,
        payload: Bytes,
    },
    EmitOutput {
        payload: Bytes,
    },
    AttachInvocation {
        invocation_id: u64,
    },
    GetInvocationOutput {
        invocation_id: u64,
        value: Option<Bytes>,
    },
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StateMachineState {
    pub id: StateMachineId,
    pub state_table: BTreeMap<StateKey, Bytes>,
    pub next_entry_index: u32,
    pub logical_clock: LogicalTime,
}

impl StateMachineState {
    pub fn new(id: StateMachineId) -> Self {
        Self {
            id,
            state_table: BTreeMap::new(),
            next_entry_index: 0,
            logical_clock: LogicalTime(0),
        }
    }

    pub fn get(&self, key: &StateKey) -> Option<&Bytes> {
        assert!(self.state_table.len() <= 1_048_576);
        assert!(key.0.len() <= 1_048_576);
        self.state_table.get(key)
    }

    pub fn set(&mut self, key: StateKey, value: Bytes) {
        assert!(self.state_table.len() <= 1_048_576);
        assert!(key.0.len() <= 1_048_576);
        assert!(value.0.len() <= 1_048_576);
        self.state_table.insert(key, value);
    }

    pub fn remove(&mut self, key: &StateKey) -> Option<Bytes> {
        assert!(self.state_table.len() <= 1_048_576);
        assert!(key.0.len() <= 1_048_576);
        self.state_table.remove(key)
    }

    pub fn clear(&mut self) {
        assert!(self.state_table.len() <= 1_048_576);
        self.state_table.clear();
    }

    pub fn len(&self) -> usize {
        assert!(self.state_table.len() <= 1_048_576);
        self.state_table.len()
    }

    pub fn is_empty(&self) -> bool {
        assert!(self.state_table.len() <= 1_048_576);
        self.state_table.is_empty()
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PartitionState {
    pub id: PartitionId,
    pub leader_epoch: LeaderEpoch,
    pub next_lsn: u64,
    pub state_machines: BTreeMap<StateMachineId, StateMachineState>,
}

impl PartitionState {
    pub fn new(id: PartitionId) -> Self {
        Self {
            id,
            leader_epoch: LeaderEpoch::INVALID,
            next_lsn: 0,
            state_machines: BTreeMap::new(),
        }
    }

    pub fn get_state_machine(&self, id: &StateMachineId) -> Option<&StateMachineState> {
        assert!(self.state_machines.len() <= 65_536);
        self.state_machines.get(id)
    }

    pub fn get_state_machine_mut(&mut self, id: &StateMachineId) -> Option<&mut StateMachineState> {
        assert!(self.state_machines.len() <= 65_536);
        self.state_machines.get_mut(id)
    }

    pub fn insert_state_machine(&mut self, state: StateMachineState) {
        assert!(self.state_machines.len() <= 65_536);
        self.state_machines.insert(state.id, state);
    }

    pub fn remove_state_machine(&mut self, id: &StateMachineId) -> Option<StateMachineState> {
        assert!(self.state_machines.len() <= 65_536);
        self.state_machines.remove(id)
    }

    pub fn state_machine_count(&self) -> usize {
        assert!(self.state_machines.len() <= 65_536);
        self.state_machines.len()
    }

    pub fn is_empty(&self) -> bool {
        assert!(self.state_machines.len() <= 65_536);
        self.state_machines.is_empty()
    }
}

#[cfg(test)]
mod tests;
