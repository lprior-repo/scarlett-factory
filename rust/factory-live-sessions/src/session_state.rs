use serde_json::{Map, Value};

#[derive(Debug, Clone, PartialEq)]
pub struct StateChanged {
    pub state: Map<String, Value>,
    pub changed_keys: Vec<String>,
}

pub struct Update<R> {
    pub updates: Option<Map<String, Value>>,
    pub result: R,
}

#[derive(Debug, Default, Clone, PartialEq)]
pub struct SessionState {
    state: Map<String, Value>,
}

impl SessionState {
    pub fn new(initial: Map<String, Value>) -> Self {
        Self { state: initial }
    }

    pub fn get(&self) -> &Map<String, Value> {
        &self.state
    }

    pub fn set(&mut self, updates: Map<String, Value>, emit: &mut impl FnMut(StateChanged)) {
        self.apply(updates, emit);
    }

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
