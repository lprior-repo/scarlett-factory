//! Session state: the Rust side of `session.state` (`get`, merging `set`, and single-key writes).

use std::sync::{Mutex, MutexGuard, PoisonError};

use serde_json::{Map, Value};

/// Key/value state of one live session, shared by the request path and the turn loop.
#[derive(Debug, Default)]
pub struct LiveSessionState {
    values: Mutex<Map<String, Value>>,
    policies: Mutex<Map<String, Value>>,
    /// `session.model`: the model the session runs on; `None` until one is switched in.
    model: Mutex<Option<String>>,
    /// `session.model.setDefault`: the model `reset` restores; `None` until one is recorded.
    default_model: Mutex<Option<String>>,
    /// `session.subagents.model`: the model set per agent type (`explore`, `plan`, `execute`).
    subagent_models: Mutex<Map<String, Value>>,
}

impl LiveSessionState {
    pub fn new(initial: Map<String, Value>) -> Self {
        Self {
            values: Mutex::new(initial),
            ..Self::default()
        }
    }

    fn lock(&self) -> MutexGuard<'_, Map<String, Value>> {
        // Every write is a single insert or extend, so a poisoned map is still whole.
        self.values.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// `session.state.set(key, undefined)`: the key is removed from the state.
    pub fn remove(&self, key: &str) {
        self.lock().remove(key);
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

    /// `session.model.switch(modelId)`: the session now runs on `model_id`.
    pub fn switch_model(&self, model_id: &str) {
        *self.model.lock().unwrap_or_else(PoisonError::into_inner) = Some(model_id.to_owned());
    }

    /// `session.model.get()`: the model the session runs on, if one was switched in.
    pub fn model(&self) -> Option<String> {
        self.model
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// `session.model.setDefault({modelId})`.
    pub fn set_default_model(&self, model_id: &str) {
        *self
            .default_model
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(model_id.to_owned());
    }

    /// The model `reset` restores, if one was recorded.
    pub fn default_model(&self) -> Option<String> {
        self.default_model
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// `session.subagents.model.set({modelId, agentType})`.
    pub fn set_subagent_model(&self, agent_type: &str, model_id: &str) {
        self.subagent_models
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(agent_type.to_owned(), Value::String(model_id.to_owned()));
    }

    /// The model set for `agent_type`, if any.
    pub fn subagent_model(&self, agent_type: &str) -> Option<String> {
        self.subagent_models
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(agent_type)
            .and_then(Value::as_str)
            .map(str::to_owned)
    }

    fn policy_lock(&self) -> MutexGuard<'_, Map<String, Value>> {
        self.policies.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    use super::LiveSessionState;

    #[test]
    fn switched_model_is_read_back_and_replaced() {
        let state = LiveSessionState::default();
        assert_eq!(state.model(), None);
        state.switch_model("openai/gpt-a");
        state.switch_model("openai/gpt-b");
        assert_eq!(state.model().as_deref(), Some("openai/gpt-b"));
    }

    #[test]
    fn subagent_models_are_kept_per_agent_type() {
        let state = LiveSessionState::default();
        state.set_subagent_model("explore", "openai/gpt-a");
        state.set_subagent_model("plan", "openai/gpt-b");
        assert_eq!(
            state.subagent_model("explore").as_deref(),
            Some("openai/gpt-a")
        );
        assert_eq!(
            state.subagent_model("plan").as_deref(),
            Some("openai/gpt-b")
        );
        assert_eq!(state.subagent_model("execute"), None);
    }
}
