//! The deterministic state machine driver.
//!
//! A state machine is a deterministic function of its journal: applying the
//! same sequence of entries, in the same order, from the same genesis state
//! always produces the same state and the same effects. The driver therefore
//! keeps a durable [`State`] (state table + journal) and applies each
//! [`Entry`] by mutating the state and emitting [`Effect`]s.
//!
//! [`Snapshot`] captures the full durable state so a machine can be restored
//! and continued from a checkpoint; [`Replay`] replays a journal from genesis
//! or from a snapshot and verifies that the result is deterministic.

use std::collections::BTreeMap;
use std::fmt;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use thiserror::Error;

/// Deterministic identity of a state machine: a partition key plus an
/// invocation id. Ordering is by partition key, then invocation id.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct StateMachineId {
    pub partition_key: u64,
    pub invocation_id: u64,
}

impl StateMachineId {
    pub fn new(partition_key: u64, invocation_id: u64) -> Self {
        Self {
            partition_key,
            invocation_id,
        }
    }
}

impl fmt::Display for StateMachineId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{}:{}",
            self.partition_key, self.invocation_id
        )
    }
}

/// Index of an entry in the journal, assigned deterministically from 0.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct EntryIndex(pub u32);

/// Index of a command within an entry, used to address completions.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct CommandIndex(pub u32);

/// Key of a durable state entry.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct StateKey(pub String);

/// Opaque bytes payload.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Bytes(pub Vec<u8>);

impl Bytes {
    pub fn from_slice(data: &[u8]) -> Self {
        Self(data.to_vec())
    }

    pub fn as_slice(&self) -> &[u8] {
        &self.0
    }
}

/// Logical time of the deterministic clock. Advanced once per applied entry.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct LogicalTime(pub u64);

/// A command in the journal. Each command is applied deterministically
/// against the durable state and produces [`Effect`]s.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Command {
    Input(InputCommand),
    Call(CallCommand),
    GetState(GetStateCommand),
    SetState(SetStateCommand),
    ClearState(ClearStateCommand),
    ClearAllState,
    Sleep(SleepCommand),
    Timer(TimerCommand),
    Notify(NotifyCommand),
    Invoke(InvokeCommand),
    CompleteAwakeable(CompleteAwakeableCommand),
    CompletePromise(CompletePromiseCommand),
    GetLazyState(GetLazyStateCommand),
    GetLazyStateKeys(GetLazyStateKeysCommand),
    PeekPromise(PeekPromiseCommand),
    GetPromise(GetPromiseCommand),
    GetInvocationOutput(GetInvocationOutputCommand),
    SendSignal(SendSignalCommand),
    AttachInvocation(AttachInvocationCommand),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InputCommand {
    pub headers: BTreeMap<String, Bytes>,
    pub payload: Bytes,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CallCommand {
    pub target: StateMachineId,
    pub payload: Bytes,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GetStateCommand {
    pub key: StateKey,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SetStateCommand {
    pub key: StateKey,
    pub value: Bytes,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClearStateCommand {
    pub key: StateKey,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SleepCommand {
    pub wake_at: LogicalTime,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimerCommand {
    pub fire_at: LogicalTime,
    pub payload: Bytes,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NotifyCommand {
    pub target: StateMachineId,
    pub payload: Bytes,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InvokeCommand {
    pub target: StateMachineId,
    pub payload: Bytes,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompleteAwakeableCommand {
    pub awakeable_id: u64,
    pub payload: Bytes,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompletePromiseCommand {
    pub promise_id: u64,
    pub payload: Bytes,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GetLazyStateCommand {
    pub key: StateKey,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GetLazyStateKeysCommand {
    pub prefix: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeekPromiseCommand {
    pub promise_id: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GetPromiseCommand {
    pub promise_id: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GetInvocationOutputCommand {
    pub invocation_id: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SendSignalCommand {
    pub target: StateMachineId,
    pub signal: String,
    pub payload: Bytes,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AttachInvocationCommand {
    pub invocation_id: u64,
}

/// A journal entry: a command and its optional completion.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    pub index: EntryIndex,
    pub command: Command,
    pub completion: Option<Completion>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Completion {
    pub command_index: CommandIndex,
    pub payload: Bytes,
}

/// The deterministic effect produced when applying an [`Entry`]. Effects are
/// pure functions of the durable state and the entry; they describe what the
/// outside world should do, and are replayed identically on every run.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Effect {
    WriteState(StateKey, Bytes),
    DeleteState(StateKey),
    ClearAllState,
    ScheduleTimer(TimerCommand),
    Call(CallCommand),
    Notify(NotifyCommand),
    Invoke(InvokeCommand),
    CompleteAwakeable(CompleteAwakeableCommand),
    CompletePromise(CompletePromiseCommand),
    EmitOutput(Bytes),
    ReadState(StateKey, Option<Bytes>),
    ReadLazyState(StateKey, Option<Bytes>),
    ReadLazyStateKeys(Vec<StateKey>),
    PeekPromise(u64, Option<Bytes>),
    GetPromise(u64, Option<Bytes>),
    GetInvocationOutput(u64, Option<Bytes>),
    SendSignal(SendSignalCommand),
    AttachInvocation(AttachInvocationCommand),
}

/// The durable state of a state machine: the state table and the journal of
/// completed entries. All maps are ordered so serialization and replay are
/// deterministic.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct State {
    pub state_table: BTreeMap<StateKey, Bytes>,
    pub journal: BTreeMap<EntryIndex, Entry>,
    pub next_index: EntryIndex,
    pub logical_clock: LogicalTime,
}

impl State {
    /// Canonical serialization used for the deterministic state hash.
    fn canonical_json(&self) -> Vec<u8> {
        serde_json::to_vec(self).expect("state is always serializable")
    }

    /// SHA-256 over the canonical serialization.
    pub fn hash(&self) -> [u8; 32] {
        let mut hasher = Sha256::new();
        hasher.update(self.canonical_json());
        hasher.finalize().try_into().expect("sha256 is 32 bytes")
    }
}

/// The state machine driver. Applies entries deterministically to the
/// durable [`State`] and emits [`Effect`]s.
pub struct StateMachine {
    pub id: StateMachineId,
    pub state: State,
}

impl StateMachine {
    pub fn new(id: StateMachineId) -> Self {
        Self {
            id,
            state: State::default(),
        }
    }

    /// Apply one entry. The entry is stamped with the next deterministic
    /// index and the logical clock is advanced. Returns the effects the
    /// entry produced.
    pub fn apply(&mut self, mut entry: Entry) -> Result<Vec<Effect>, Error> {
        entry.index = self.state.next_index;
        self.state.next_index.0 += 1;
        self.state.logical_clock.0 += 1;

        let effects = self.apply_entry(&entry)?;
        self.state.journal.insert(entry.index, entry);
        Ok(effects)
    }

    fn apply_entry(&mut self, entry: &Entry) -> Result<Vec<Effect>, Error> {
        match &entry.command {
            Command::Input(input) => Ok(vec![Effect::EmitOutput(input.payload.clone())]),
            Command::Call(call) => Ok(vec![Effect::Call(call.clone())]),
            Command::GetState(cmd) => {
                let value = self.state.state_table.get(&cmd.key).cloned();
                Ok(vec![Effect::ReadState(cmd.key.clone(), value)])
            }
            Command::SetState(cmd) => {
                self.state.state_table.insert(cmd.key.clone(), cmd.value.clone());
                Ok(vec![Effect::WriteState(cmd.key.clone(), cmd.value.clone())])
            }
            Command::ClearState(cmd) => {
                self.state.state_table.remove(&cmd.key);
                Ok(vec![Effect::DeleteState(cmd.key.clone())])
            }
            Command::ClearAllState => {
                self.state.state_table.clear();
                Ok(vec![Effect::ClearAllState])
            }
            Command::Sleep(cmd) => Ok(vec![Effect::ScheduleTimer(TimerCommand {
                fire_at: cmd.wake_at,
                payload: Bytes::from_slice(b"sleep"),
            })]),
            Command::Timer(cmd) => Ok(vec![Effect::ScheduleTimer(cmd.clone())]),
            Command::Notify(cmd) => Ok(vec![Effect::Notify(cmd.clone())]),
            Command::Invoke(cmd) => Ok(vec![Effect::Invoke(cmd.clone())]),
            Command::CompleteAwakeable(cmd) => Ok(vec![Effect::CompleteAwakeable(cmd.clone())]),
            Command::CompletePromise(cmd) => Ok(vec![Effect::CompletePromise(cmd.clone())]),
            Command::GetLazyState(cmd) => {
                let value = self.state.state_table.get(&cmd.key).cloned();
                Ok(vec![Effect::ReadLazyState(cmd.key.clone(), value)])
            }
            Command::GetLazyStateKeys(cmd) => {
                let keys = self
                    .state
                    .state_table
                    .keys()
                    .filter(|k| k.0.starts_with(&cmd.prefix))
                    .cloned()
                    .collect();
                Ok(vec![Effect::ReadLazyStateKeys(keys)])
            }
            Command::PeekPromise(cmd) => {
                let value = self.state.state_table.get(&StateKey(format!("promise:{}", cmd.promise_id))).cloned();
                Ok(vec![Effect::PeekPromise(cmd.promise_id, value)])
            }
            Command::GetPromise(cmd) => {
                let value = self.state.state_table.get(&StateKey(format!("promise:{}", cmd.promise_id))).cloned();
                Ok(vec![Effect::GetPromise(cmd.promise_id, value)])
            }
            Command::GetInvocationOutput(cmd) => {
                let value = self
                    .state
                    .state_table
                    .get(&StateKey(format!("output:{}", cmd.invocation_id)))
                    .cloned();
                Ok(vec![Effect::GetInvocationOutput(cmd.invocation_id, value)])
            }
            Command::SendSignal(cmd) => Ok(vec![Effect::SendSignal(cmd.clone())]),
            Command::AttachInvocation(cmd) => Ok(vec![Effect::AttachInvocation(cmd.clone())]),
        }
    }

    /// Capture the full durable state as a [`Snapshot`].
    pub fn snapshot(&self) -> Snapshot {
        Snapshot {
            id: self.id,
            state: self.state.clone(),
            checksum: self.state.hash(),
        }
    }

    /// Restore a machine from a [`Snapshot`], verifying its checksum.
    pub fn restore(snapshot: &Snapshot) -> Result<Self, Error> {
        snapshot.verify()?;
        Ok(Self {
            id: snapshot.id,
            state: snapshot.state.clone(),
        })
    }
}

/// A checkpoint of a state machine's durable state. Restoring from a snapshot
/// and replaying the remaining entries yields the same state as replaying
/// the whole journal from genesis.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Snapshot {
    pub id: StateMachineId,
    pub state: State,
    pub checksum: [u8; 32],
}

impl Snapshot {
    /// Serialize to JSON bytes.
    pub fn serialize(&self) -> Result<Vec<u8>, Error> {
        serde_json::to_vec(self).map_err(Error::Serialize)
    }

    /// Deserialize from JSON bytes.
    pub fn deserialize(bytes: &[u8]) -> Result<Self, Error> {
        serde_json::from_slice(bytes).map_err(Error::Deserialize)
    }

    /// Verify the state hash matches the stored checksum.
    pub fn verify(&self) -> Result<(), Error> {
        if self.state.hash() == self.checksum {
            Ok(())
        } else {
            Err(Error::ChecksumMismatch)
        }
    }
}

/// Deterministic replay of a journal.
pub struct Replay;

impl Replay {
    /// Replay a journal from genesis. Returns the machine and the effects
    /// produced, in order.
    pub fn replay(id: StateMachineId, entries: &[Entry]) -> Result<(StateMachine, Vec<Effect>), Error> {
        let mut machine = StateMachine::new(id);
        let mut effects = Vec::new();
        for entry in entries {
            effects.extend(machine.apply(entry.clone())?);
        }
        Ok((machine, effects))
    }

    /// Replay a journal from a snapshot, applying the entries that follow
    /// the snapshot's next index.
    pub fn replay_from_snapshot(
        snapshot: &Snapshot,
        entries: &[Entry],
    ) -> Result<(StateMachine, Vec<Effect>), Error> {
        let mut machine = StateMachine::restore(snapshot)?;
        let mut effects = Vec::new();
        for entry in entries {
            effects.extend(machine.apply(entry.clone())?);
        }
        Ok((machine, effects))
    }

    /// Verify that replaying a journal twice from genesis yields identical
    /// state and identical effects.
    pub fn verify_deterministic(
        id: StateMachineId,
        entries: &[Entry],
    ) -> Result<bool, Error> {
        let (first, first_effects) = Self::replay(id, entries)?;
        let (second, second_effects) = Self::replay(id, entries)?;
        Ok(first.state == second.state && first_effects == second_effects)
    }
}

#[derive(Debug, Error)]
pub enum Error {
    #[error("state machine {0} is already at index {1:?}")]
    DuplicateIndex(StateMachineId, EntryIndex),
    #[error("snapshot checksum mismatch")]
    ChecksumMismatch,
    #[error("failed to serialize snapshot: {0}")]
    Serialize(#[source] serde_json::Error),
    #[error("failed to deserialize snapshot: {0}")]
    Deserialize(#[source] serde_json::Error),
}

#[cfg(test)]
mod tests {
    use super::*;

    fn machine(id: u64) -> StateMachine {
        StateMachine::new(StateMachineId::new(1, id))
    }

    fn set(key: &str, value: &[u8]) -> Entry {
        Entry {
            index: EntryIndex(0),
            command: Command::SetState(SetStateCommand {
                key: StateKey(key.to_string()),
                value: Bytes::from_slice(value),
            }),
            completion: None,
        }
    }

    fn get(key: &str) -> Entry {
        Entry {
            index: EntryIndex(0),
            command: Command::GetState(GetStateCommand {
                key: StateKey(key.to_string()),
            }),
            completion: None,
        }
    }

    #[test]
    fn set_then_get_returns_value() {
        let mut m = machine(1);
        let effects = m.apply(set("k", b"v")).unwrap();
        assert_eq!(
            effects,
            vec![Effect::WriteState(
                StateKey("k".into()),
                Bytes::from_slice(b"v")
            )]
        );
        let effects = m.apply(get("k")).unwrap();
        assert_eq!(
            effects,
            vec![Effect::ReadState(
                StateKey("k".into()),
                Some(Bytes::from_slice(b"v"))
            )]
        );
    }

    #[test]
    fn clear_state_removes_key() {
        let mut m = machine(1);
        m.apply(set("k", b"v")).unwrap();
        let effects = m
            .apply(Entry {
                index: EntryIndex(0),
                command: Command::ClearState(ClearStateCommand {
                    key: StateKey("k".into()),
                }),
                completion: None,
            })
            .unwrap();
        assert_eq!(effects, vec![Effect::DeleteState(StateKey("k".into()))]);
        assert!(!m.state.state_table.contains_key(&StateKey("k".into())));
    }

    #[test]
    fn clear_all_state_empties_table() {
        let mut m = machine(1);
        m.apply(set("a", b"1")).unwrap();
        m.apply(set("b", b"2")).unwrap();
        let effects = m
            .apply(Entry {
                index: EntryIndex(0),
                command: Command::ClearAllState,
                completion: None,
            })
            .unwrap();
        assert_eq!(effects, vec![Effect::ClearAllState]);
        assert!(m.state.state_table.is_empty());
    }

    #[test]
    fn replay_is_deterministic() {
        let entries = vec![
            set("k", b"v"),
            get("k"),
            Entry {
                index: EntryIndex(0),
                command: Command::Sleep(SleepCommand {
                    wake_at: LogicalTime(10),
                }),
                completion: None,
            },
        ];
        assert!(Replay::verify_deterministic(StateMachineId::new(1, 1), &entries).unwrap());
    }

    #[test]
    fn snapshot_restore_continues_deterministically() {
        let mut m = machine(1);
        m.apply(set("a", b"1")).unwrap();
        let snap = m.snapshot();
        let mut restored = StateMachine::restore(&snap).unwrap();
        restored.apply(set("b", b"2")).unwrap();

        let (full, _) = Replay::replay(
            StateMachineId::new(1, 1),
            &[set("a", b"1"), set("b", b"2")],
        )
        .unwrap();
        assert_eq!(restored.state, full.state);
    }

    #[test]
    fn snapshot_serialize_roundtrip() {
        let mut m = machine(1);
        m.apply(set("k", b"v")).unwrap();
        let snap = m.snapshot();
        let bytes = snap.serialize().unwrap();
        let restored = Snapshot::deserialize(&bytes).unwrap();
        assert_eq!(restored, snap);
        restored.verify().unwrap();
    }

    #[test]
    fn snapshot_checksum_detects_tampering() {
        let mut m = machine(1);
        m.apply(set("k", b"v")).unwrap();
        let mut snap = m.snapshot();
        snap.state.state_table.insert(
            StateKey("evil".into()),
            Bytes::from_slice(b"x"),
        );
        assert!(snap.verify().is_err());
    }

    #[test]
    fn replay_from_snapshot_equals_replay_from_genesis() {
        let entries = vec![set("a", b"1"), set("b", b"2"), get("a")];
        let (from_genesis, effects_genesis) =
            Replay::replay(StateMachineId::new(1, 1), &entries).unwrap();

        let mut prefix = StateMachine::new(StateMachineId::new(1, 1));
        prefix.apply(entries[0].clone()).unwrap();
        let snap = prefix.snapshot();
        let (from_snapshot, effects_snapshot) =
            Replay::replay_from_snapshot(&snap, &entries[1..]).unwrap();

        assert_eq!(from_genesis.state, from_snapshot.state);
        assert_eq!(effects_snapshot, effects_genesis[1..]);
    }

    #[test]
    fn state_machine_id_orders_deterministically() {
        let mut ids: Vec<StateMachineId> = (1..=5).map(|i| StateMachineId::new(1, i)).collect();
        ids.sort();
        assert_eq!(ids, (1..=5).map(|i| StateMachineId::new(1, i)).collect::<Vec<_>>());
    }
}
