use std::collections::BTreeMap;
use std::fmt;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use thiserror::Error;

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
        write!(f, "{}:{}", self.partition_key, self.invocation_id)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct EntryIndex(pub u32);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct CommandIndex(pub u32);

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct StateKey(pub String);

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Bytes(pub Vec<u8>);

impl Bytes {
    pub fn from_slice(data: &[u8]) -> Self {
        Self(data.to_vec())
    }

    pub fn as_slice(&self) -> &[u8] {
        self.0.as_slice()
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct LogicalTime(pub u64);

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

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct State {
    pub state_table: BTreeMap<StateKey, Bytes>,
    pub journal: BTreeMap<EntryIndex, Entry>,
    pub next_index: EntryIndex,
    pub logical_clock: LogicalTime,
}

impl State {
    fn canonical_json(&self) -> Vec<u8> {
        let Ok(bytes) = serde_json::to_vec(self) else {
            panic!("state serialization failed");
        };
        bytes
    }

    pub fn hash(&self) -> [u8; 32] {
        let canonical = self.canonical_json();
        let mut hasher = Sha256::new();
        hasher.update(&canonical);
        let digest = hasher.finalize();
        digest.into()
    }
}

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

    pub fn apply(&mut self, mut entry: Entry) -> Result<Vec<Effect>, Error> {
        let next_index = self
            .state
            .next_index
            .0
            .checked_add(1)
            .ok_or(Error::IndexOverflow(self.id))?;
        let next_clock = self
            .state
            .logical_clock
            .0
            .checked_add(1)
            .ok_or(Error::ClockOverflow(self.id))?;
        entry.index = self.state.next_index;
        self.state.next_index = EntryIndex(next_index);
        self.state.logical_clock = LogicalTime(next_clock);
        let effects = self.apply_entry(&entry)?;
        self.state.journal.insert(entry.index, entry);
        Ok(effects)
    }

    fn apply_entry(&mut self, entry: &Entry) -> Result<Vec<Effect>, Error> {
        assert!(entry.index.0 <= self.state.next_index.0);
        assert!(!self.state.journal.contains_key(&entry.index));
        match &entry.command {
            Command::Input(cmd) => self.apply_input(cmd),
            Command::Call(cmd) => self.apply_call(cmd),
            Command::GetState(cmd) => self.apply_get_state(cmd),
            Command::SetState(cmd) => self.apply_set_state(cmd),
            Command::ClearState(cmd) => self.apply_clear_state(cmd),
            Command::ClearAllState => self.apply_clear_all_state(),
            Command::Sleep(cmd) => self.apply_sleep(cmd),
            Command::Timer(cmd) => self.apply_timer(cmd),
            Command::Notify(cmd) => self.apply_notify(cmd),
            Command::Invoke(cmd) => self.apply_invoke(cmd),
            Command::CompleteAwakeable(cmd) => self.apply_complete_awakeable(cmd),
            Command::CompletePromise(cmd) => self.apply_complete_promise(cmd),
            Command::GetLazyState(cmd) => self.apply_get_lazy_state(cmd),
            Command::GetLazyStateKeys(cmd) => self.apply_get_lazy_state_keys(cmd),
            Command::PeekPromise(cmd) => self.apply_peek_promise(cmd),
            Command::GetPromise(cmd) => self.apply_get_promise(cmd),
            Command::GetInvocationOutput(cmd) => self.apply_get_invocation_output(cmd),
            Command::SendSignal(cmd) => self.apply_send_signal(cmd),
            Command::AttachInvocation(cmd) => self.apply_attach_invocation(cmd),
        }
    }

    fn apply_input(&self, cmd: &InputCommand) -> Result<Vec<Effect>, Error> {
        let effects = vec![Effect::EmitOutput(cmd.payload.clone())];
        Ok(effects)
    }

    fn apply_call(&self, cmd: &CallCommand) -> Result<Vec<Effect>, Error> {
        let effects = vec![Effect::Call(cmd.clone())];
        Ok(effects)
    }

    fn apply_get_state(&self, cmd: &GetStateCommand) -> Result<Vec<Effect>, Error> {
        let value = self.state.state_table.get(&cmd.key).cloned();
        let effects = vec![Effect::ReadState(cmd.key.clone(), value)];
        Ok(effects)
    }

    fn apply_set_state(&mut self, cmd: &SetStateCommand) -> Result<Vec<Effect>, Error> {
        self.state
            .state_table
            .insert(cmd.key.clone(), cmd.value.clone());
        let effects = vec![Effect::WriteState(cmd.key.clone(), cmd.value.clone())];
        Ok(effects)
    }

    fn apply_clear_state(&mut self, cmd: &ClearStateCommand) -> Result<Vec<Effect>, Error> {
        self.state.state_table.remove(&cmd.key);
        assert!(!self.state.state_table.contains_key(&cmd.key));
        let effects = vec![Effect::DeleteState(cmd.key.clone())];
        Ok(effects)
    }

    fn apply_clear_all_state(&mut self) -> Result<Vec<Effect>, Error> {
        self.state.state_table.clear();
        let effects = vec![Effect::ClearAllState];
        Ok(effects)
    }

    fn apply_sleep(&self, cmd: &SleepCommand) -> Result<Vec<Effect>, Error> {
        let timer = TimerCommand {
            fire_at: cmd.wake_at,
            payload: Bytes::from_slice(b"sleep"),
        };
        let effects = vec![Effect::ScheduleTimer(timer)];
        Ok(effects)
    }

    fn apply_timer(&self, cmd: &TimerCommand) -> Result<Vec<Effect>, Error> {
        let effects = vec![Effect::ScheduleTimer(cmd.clone())];
        Ok(effects)
    }

    fn apply_notify(&self, cmd: &NotifyCommand) -> Result<Vec<Effect>, Error> {
        let effects = vec![Effect::Notify(cmd.clone())];
        Ok(effects)
    }

    fn apply_invoke(&self, cmd: &InvokeCommand) -> Result<Vec<Effect>, Error> {
        let effects = vec![Effect::Invoke(cmd.clone())];
        Ok(effects)
    }

    fn apply_complete_awakeable(
        &self,
        cmd: &CompleteAwakeableCommand,
    ) -> Result<Vec<Effect>, Error> {
        let effects = vec![Effect::CompleteAwakeable(cmd.clone())];
        Ok(effects)
    }

    fn apply_complete_promise(&self, cmd: &CompletePromiseCommand) -> Result<Vec<Effect>, Error> {
        let effects = vec![Effect::CompletePromise(cmd.clone())];
        Ok(effects)
    }

    fn apply_get_lazy_state(&self, cmd: &GetLazyStateCommand) -> Result<Vec<Effect>, Error> {
        let value = self.state.state_table.get(&cmd.key).cloned();
        let effects = vec![Effect::ReadLazyState(cmd.key.clone(), value)];
        Ok(effects)
    }

    fn apply_get_lazy_state_keys(
        &self,
        cmd: &GetLazyStateKeysCommand,
    ) -> Result<Vec<Effect>, Error> {
        let keys: Vec<StateKey> = self
            .state
            .state_table
            .keys()
            .filter(|k| k.0.starts_with(&cmd.prefix))
            .cloned()
            .collect();
        let effects = vec![Effect::ReadLazyStateKeys(keys)];
        Ok(effects)
    }

    fn promise_key(promise_id: u64) -> StateKey {
        StateKey(format!("promise:{}", promise_id))
    }

    fn output_key(invocation_id: u64) -> StateKey {
        StateKey(format!("output:{}", invocation_id))
    }

    fn apply_peek_promise(&self, cmd: &PeekPromiseCommand) -> Result<Vec<Effect>, Error> {
        let value = self
            .state
            .state_table
            .get(&Self::promise_key(cmd.promise_id))
            .cloned();
        let effects = vec![Effect::PeekPromise(cmd.promise_id, value)];
        Ok(effects)
    }

    fn apply_get_promise(&self, cmd: &GetPromiseCommand) -> Result<Vec<Effect>, Error> {
        let value = self
            .state
            .state_table
            .get(&Self::promise_key(cmd.promise_id))
            .cloned();
        let effects = vec![Effect::GetPromise(cmd.promise_id, value)];
        Ok(effects)
    }

    fn apply_get_invocation_output(
        &self,
        cmd: &GetInvocationOutputCommand,
    ) -> Result<Vec<Effect>, Error> {
        let value = self
            .state
            .state_table
            .get(&Self::output_key(cmd.invocation_id))
            .cloned();
        let effects = vec![Effect::GetInvocationOutput(cmd.invocation_id, value)];
        Ok(effects)
    }

    fn apply_send_signal(&self, cmd: &SendSignalCommand) -> Result<Vec<Effect>, Error> {
        let effects = vec![Effect::SendSignal(cmd.clone())];
        Ok(effects)
    }

    fn apply_attach_invocation(&self, cmd: &AttachInvocationCommand) -> Result<Vec<Effect>, Error> {
        let effects = vec![Effect::AttachInvocation(cmd.clone())];
        Ok(effects)
    }

    pub fn snapshot(&self) -> Snapshot {
        let checksum = self.state.hash();
        Snapshot {
            id: self.id,
            state: self.state.clone(),
            checksum,
        }
    }

    pub fn restore(snapshot: &Snapshot) -> Result<Self, Error> {
        snapshot.verify()?;
        let machine = Self {
            id: snapshot.id,
            state: snapshot.state.clone(),
        };
        Ok(machine)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Snapshot {
    pub id: StateMachineId,
    pub state: State,
    pub checksum: [u8; 32],
}

impl Snapshot {
    pub fn serialize(&self) -> Result<Vec<u8>, Error> {
        let bytes = serde_json::to_vec(self).map_err(Error::Serialize)?;
        Ok(bytes)
    }

    pub fn deserialize(bytes: &[u8]) -> Result<Self, Error> {
        assert!(!bytes.is_empty());
        let snapshot: Self = serde_json::from_slice(bytes).map_err(Error::Deserialize)?;
        Ok(snapshot)
    }

    pub fn verify(&self) -> Result<(), Error> {
        let computed = self.state.hash();
        if computed == self.checksum {
            Ok(())
        } else {
            Err(Error::ChecksumMismatch)
        }
    }
}

pub struct Replay;

impl Replay {
    pub fn replay(
        id: StateMachineId,
        entries: &[Entry],
    ) -> Result<(StateMachine, Vec<Effect>), Error> {
        let mut machine = StateMachine::new(id);
        let mut effects: Vec<Effect> = Vec::new();
        let mut applied_count = 0usize;
        for entry in entries {
            effects.extend(machine.apply(entry.clone())?);
            applied_count = match applied_count.checked_add(1) {
                Some(next) => next,
                None => return Err(Error::ReplayOverflow),
            };
        }
        Ok((machine, effects))
    }

    pub fn replay_from_snapshot(
        snapshot: &Snapshot,
        entries: &[Entry],
    ) -> Result<(StateMachine, Vec<Effect>), Error> {
        let mut machine = StateMachine::restore(snapshot)?;
        let mut effects: Vec<Effect> = Vec::new();
        let mut applied_count = 0usize;
        for entry in entries {
            effects.extend(machine.apply(entry.clone())?);
            applied_count = match applied_count.checked_add(1) {
                Some(next) => next,
                None => return Err(Error::ReplayOverflow),
            };
        }
        assert!(machine.state.journal.len() >= snapshot.state.journal.len());
        Ok((machine, effects))
    }

    pub fn verify_deterministic(id: StateMachineId, entries: &[Entry]) -> Result<bool, Error> {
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
    #[error("state machine {0} entry index overflow")]
    IndexOverflow(StateMachineId),
    #[error("state machine {0} logical clock overflow")]
    ClockOverflow(StateMachineId),
    #[error("replay overflow")]
    ReplayOverflow,
}

#[cfg(test)]
mod tests;
