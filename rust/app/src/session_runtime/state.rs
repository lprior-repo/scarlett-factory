use std::sync::{Mutex, MutexGuard, PoisonError};

use serde_json::{Map, Value};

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
        self.values.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn get(&self) -> Map<String, Value> {
        self.lock().clone()
    }

    pub fn value(&self, key: &str) -> Option<Value> {
        self.lock().get(key).cloned()
    }

    pub fn set(&self, key: impl Into<String>, value: Value) {
        self.lock().insert(key.into(), value);
    }

    pub fn merge(&self, updates: Map<String, Value>) {
        self.lock().extend(updates);
    }

    pub fn set_policy(&self, tool: &str, policy: &str) {
        self.policy_lock()
            .insert(tool.to_owned(), Value::String(policy.to_owned()));
    }

    pub fn policy(&self, tool: &str) -> Option<Value> {
        self.policy_lock().get(tool).cloned()
    }

    fn policy_lock(&self) -> MutexGuard<'_, Map<String, Value>> {
        self.policies.lock().unwrap_or_else(PoisonError::into_inner)
    }
}
