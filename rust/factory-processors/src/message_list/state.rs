//! `MessageStateManager` from `agent/message-list/state/MessageStateManager.ts`.
//!
//! The dist tracks message object identity in JS `Set`s. Here each set holds message ids in
//! insertion order, which is the order the dist's `serializeSourceTracking` emits. Id keys match
//! the dist's `createSourceChecker` and `isNewMessage`, which already compare by id.

use std::collections::HashSet;

use super::types::MessageSource;
use serde_json::{Map, Value};

/// Insertion-ordered set of message ids, matching JS `Set` iteration order.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct IdSet {
    order: Vec<String>,
    members: HashSet<String>,
}

impl IdSet {
    pub fn insert(&mut self, id: &str) {
        if self.members.insert(id.to_owned()) {
            self.order.push(id.to_owned());
        }
    }

    pub fn remove(&mut self, id: &str) {
        if self.members.remove(id) {
            self.order.retain(|member| member != id);
        }
    }

    pub fn contains(&self, id: &str) -> bool {
        self.members.contains(id)
    }

    pub fn clear(&mut self) {
        self.order.clear();
        self.members.clear();
    }

    pub fn iter(&self) -> impl Iterator<Item = &str> {
        self.order.iter().map(String::as_str)
    }
}

/// Snapshot of which ids belong to each source, from `createSourceChecker`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SourceChecker {
    memory: HashSet<String>,
    input: HashSet<String>,
    output: HashSet<String>,
    context: HashSet<String>,
}

impl SourceChecker {
    /// Precedence matches the dist: memory, then input, then response, then context.
    pub fn source_of(&self, id: &str) -> Option<MessageSource> {
        if self.memory.contains(id) {
            Some(MessageSource::Memory)
        } else if self.input.contains(id) {
            Some(MessageSource::Input)
        } else if self.output.contains(id) {
            Some(MessageSource::Response)
        } else if self.context.contains(id) {
            Some(MessageSource::Context)
        } else {
            None
        }
    }
}

/// Eight source sets: four live sets and their persisted twins.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MessageStateManager {
    memory: IdSet,
    new_user: IdSet,
    new_response: IdSet,
    user_context: IdSet,
    memory_persisted: IdSet,
    new_user_persisted: IdSet,
    new_response_persisted: IdSet,
    user_context_persisted: IdSet,
}

impl MessageStateManager {
    /// `addToSource`. `System` is not a tracked source in the dist and throws there.
    pub fn add_to_source(&mut self, id: &str, source: MessageSource) -> Result<(), String> {
        match source {
            MessageSource::Memory => {
                self.memory.insert(id);
                self.memory_persisted.insert(id);
            }
            MessageSource::Response => {
                self.memory.remove(id);
                self.new_response.insert(id);
                self.new_response_persisted.insert(id);
                self.new_user.remove(id);
            }
            MessageSource::Input | MessageSource::User => {
                self.new_user.insert(id);
                self.new_user_persisted.insert(id);
            }
            MessageSource::Context => {
                self.user_context.insert(id);
                self.user_context_persisted.insert(id);
            }
            MessageSource::System => {
                return Err(format!("Missing message source for message {id}"));
            }
        }
        Ok(())
    }

    /// `removeMessage`: drops the id from every live set, keeping persisted tracking.
    pub fn remove_message(&mut self, id: &str) {
        self.memory.remove(id);
        self.new_user.remove(id);
        self.new_response.remove(id);
        self.user_context.remove(id);
    }

    pub fn clear_user_messages(&mut self) {
        self.new_user.clear();
    }

    pub fn clear_response_messages(&mut self) {
        self.new_response.clear();
    }

    pub fn clear_context_messages(&mut self) {
        self.user_context.clear();
    }

    /// `clearAll`: user, response and context. Memory is left alone, as in the dist.
    pub fn clear_all(&mut self) {
        self.new_user.clear();
        self.new_response.clear();
        self.user_context.clear();
    }

    pub fn memory_messages(&self) -> &IdSet {
        &self.memory
    }

    pub fn user_messages(&self) -> &IdSet {
        &self.new_user
    }

    pub fn response_messages(&self) -> &IdSet {
        &self.new_response
    }

    pub fn context_messages(&self) -> &IdSet {
        &self.user_context
    }

    pub fn memory_messages_persisted(&self) -> &IdSet {
        &self.memory_persisted
    }

    pub fn user_messages_persisted(&self) -> &IdSet {
        &self.new_user_persisted
    }

    pub fn response_messages_persisted(&self) -> &IdSet {
        &self.new_response_persisted
    }

    pub fn context_messages_persisted(&self) -> &IdSet {
        &self.user_context_persisted
    }

    /// `createSourceChecker`: a snapshot, so later mutations do not change its answers.
    pub fn source_checker(&self) -> SourceChecker {
        let collect = |set: &IdSet| set.iter().map(str::to_owned).collect();
        SourceChecker {
            memory: collect(&self.memory),
            input: collect(&self.new_user),
            output: collect(&self.new_response),
            context: collect(&self.user_context),
        }
    }

    /// `isNewMessage` by id: true when the id is an unsaved user or response message.
    pub fn is_new_message(&self, id: &str) -> bool {
        self.new_user.contains(id) || self.new_response.contains(id)
    }

    /// `serializeSourceTracking`: the eight sets as id arrays, in dist key order.
    pub fn serialize_source_tracking(&self) -> Map<String, Value> {
        let sets: [(&str, &IdSet); 8] = [
            ("memoryMessages", &self.memory),
            ("newUserMessages", &self.new_user),
            ("newResponseMessages", &self.new_response),
            ("userContextMessages", &self.user_context),
            ("memoryMessagesPersisted", &self.memory_persisted),
            ("newUserMessagesPersisted", &self.new_user_persisted),
            ("newResponseMessagesPersisted", &self.new_response_persisted),
            ("userContextMessagesPersisted", &self.user_context_persisted),
        ];
        sets.into_iter()
            .map(|(key, set)| {
                let ids = set.iter().map(|id| Value::String(id.to_owned())).collect();
                (key.to_owned(), Value::Array(ids))
            })
            .collect()
    }
}
