use std::collections::HashSet;

use super::types::MessageSource;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ObjectKey(pub u64);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrackedMessage {
    pub key: ObjectKey,
    pub id: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ObjectSet {
    order: Vec<TrackedMessage>,
    members: HashSet<ObjectKey>,
}

impl ObjectSet {
    pub fn insert(&mut self, message: &TrackedMessage) {
        if self.members.insert(message.key) {
            self.order.push(message.clone());
        }
    }

    pub fn remove(&mut self, key: ObjectKey) {
        if self.members.remove(&key) {
            self.order.retain(|member| member.key != key);
        }
    }

    pub fn clear(&mut self) {
        self.order.clear();
        self.members.clear();
    }

    pub fn iter(&self) -> impl Iterator<Item = &TrackedMessage> {
        self.order.iter()
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SourceChecker {
    memory: HashSet<String>,
    input: HashSet<String>,
    output: HashSet<String>,
    context: HashSet<String>,
}

impl SourceChecker {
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

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MessageStateManager {
    memory: ObjectSet,
    new_user: ObjectSet,
    new_response: ObjectSet,
    user_context: ObjectSet,
    memory_persisted: ObjectSet,
    new_user_persisted: ObjectSet,
    new_response_persisted: ObjectSet,
    user_context_persisted: ObjectSet,
}

impl MessageStateManager {
    pub fn memory_messages(&self) -> &ObjectSet {
        &self.memory
    }

    pub fn response_messages(&self) -> &ObjectSet {
        &self.new_response
    }
}
