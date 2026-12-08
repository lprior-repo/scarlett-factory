//! Port of the session state store behind `live.state` (`@mastra/core` `AgentController`
//! `SessionState`): `get`, `set`, `setIf` and `update`. Every applied write merges its keys
//! into the state and reports the full state with the keys written, as `state_changed`.
//!
//! Not ported (see `rust/MAP.md`): the schema defaults and validation of `stateSchema`, the
//! per-thread preference sources with rebind, and the persistence of thread-derived keys.
//! Those are the only parts of the JS store that depend on a schema or a bound thread.

use serde_json::{Map, Value};

/// A `state_changed` notification: the full state after the write and the keys it wrote.
#[derive(Debug, Clone, PartialEq)]
pub struct StateChanged {
    pub state: Map<String, Value>,
    pub changed_keys: Vec<String>,
}

/// What an `update` updater returns: the keys to write (if any) and the value it hands back.
pub struct Update<R> {
    pub updates: Option<Map<String, Value>>,
    pub result: R,
}

/// The live state of one session.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct SessionState {
    state: Map<String, Value>,
}

impl SessionState {
    /// Start from the session's initial state, as the JS constructor does without a schema.
    pub fn new(initial: Map<String, Value>) -> Self {
        Self { state: initial }
    }

    /// The current state. Borrowed, so reads never copy.
    pub fn get(&self) -> &Map<String, Value> {
        &self.state
    }

    /// Merge `updates` into the state. An empty update writes nothing and reports nothing.
    pub fn set(&mut self, updates: Map<String, Value>, emit: &mut impl FnMut(StateChanged)) {
        self.apply(updates, emit);
    }

    /// Like `set`, but only when `should_apply` holds. Returns whether the update applied.
    pub fn set_if(
        &mut self,
        updates: Map<String, Value>,
        should_apply: impl FnOnce() -> bool,
        emit: &mut impl FnMut(StateChanged),
    ) -> bool {
        if !should_apply() {
            return false;
        }
        self.apply(updates, emit);
        true
    }

    /// Run `updater` on the current state; apply the updates it returns and hand back its result.
    pub fn update<R>(
        &mut self,
        updater: impl FnOnce(&Map<String, Value>) -> Update<R>,
        emit: &mut impl FnMut(StateChanged),
    ) -> R {
        let Update { updates, result } = updater(&self.state);
        if let Some(updates) = updates {
            self.apply(updates, emit);
        }
        result
    }

    fn apply(&mut self, updates: Map<String, Value>, emit: &mut impl FnMut(StateChanged)) {
        if updates.is_empty() {
            return;
        }
        let changed_keys = updates.keys().cloned().collect();
        self.state.extend(updates);
        emit(StateChanged {
            state: self.state.clone(),
            changed_keys,
        });
    }
}
