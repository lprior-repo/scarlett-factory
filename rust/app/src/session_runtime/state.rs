//! Session state: the Rust side of `session.state` (`get`, merging `set`, and single-key writes).

use std::sync::{Mutex, MutexGuard, PoisonError};

use serde_json::{Map, Value};

/// Key/value state of one live session, shared by the request path and the turn loop.
#[derive(Debug, Default)]
pub struct LiveSessionState {
    values: Mutex<Map<String, Value>>,
    policies: Mutex<Map<String, Value>>,
}

impl LiveSessionState {
    pub fn new(initial: Map<String, Value>) -> Self {
        Self {
            values: Mutex::new(initial),
            policies: Mutex::new(Map::new()),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Map<String, Value>> {
        // Every write is a single insert or extend, so a poisoned map is still whole.
        self.values.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// A copy of the whole state, as `session.state.get()` returns it.
    pub fn get(&self) -> Map<String, Value> {
        self.lock().clone()
    }

    pub fn value(&self, key: &str) -> Option<Value> {
        self.lock().get(key).cloned()
    }

    /// Write one key, as `session.state.set(key, value)` does.
    pub fn set(&self, key: impl Into<String>, value: Value) {
        self.lock().insert(key.into(), value);
    }

    /// Merge a patch into the state, as `session.state.set(updates)` does.
    pub fn merge(&self, updates: Map<String, Value>) {
        self.lock().extend(updates);
    }

    /// Record one tool's permission policy, as `permissions.setForTool` does.
    pub fn set_policy(&self, tool: &str, policy: &str) {
        self.policy_lock()
            .insert(tool.to_owned(), Value::String(policy.to_owned()));
    }

    /// The permission policy recorded for `tool`, if any.
    pub fn policy(&self, tool: &str) -> Option<Value> {
        self.policy_lock().get(tool).cloned()
    }

    fn policy_lock(&self) -> MutexGuard<'_, Map<String, Value>> {
        self.policies.lock().unwrap_or_else(PoisonError::into_inner)
    }
}
