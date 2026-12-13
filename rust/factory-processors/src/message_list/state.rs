use std::collections::HashSet;

use super::types::MessageSource;
use serde_json::{Map, Value};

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
    pub fn add_to_source(
        &mut self,
        message: &TrackedMessage,
        source: MessageSource,
    ) -> Result<(), String> {
        match source {
            MessageSource::Memory => {
                self.memory.insert(message);
                self.memory_persisted.insert(message);
            }
            MessageSource::Response => {
                self.memory.remove(message.key);
                self.new_response.insert(message);
                self.new_response_persisted.insert(message);
                self.new_user.remove(message.key);
            }
            MessageSource::Input | MessageSource::User => {
                self.new_user.insert(message);
                self.new_user_persisted.insert(message);
            }
            MessageSource::Context => {
                self.user_context.insert(message);
                self.user_context_persisted.insert(message);
            }
            MessageSource::System => {
                return Err("Missing message source for message [object Object]".to_owned());
            }
        }
        Ok(())
    }

    pub fn remove_message(&mut self, message: &TrackedMessage) {
        self.memory.remove(message.key);
        self.new_user.remove(message.key);
        self.new_response.remove(message.key);
        self.user_context.remove(message.key);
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

    pub fn clear_all(&mut self) {
        self.new_user.clear();
        self.new_response.clear();
        self.user_context.clear();
    }

    pub fn memory_messages(&self) -> &ObjectSet {
        &self.memory
    }

    pub fn user_messages(&self) -> &ObjectSet {
        &self.new_user
    }

    pub fn response_messages(&self) -> &ObjectSet {
        &self.new_response
    }

    pub fn context_messages(&self) -> &ObjectSet {
        &self.user_context
    }

    pub fn memory_messages_persisted(&self) -> &ObjectSet {
        &self.memory_persisted
    }

    pub fn user_messages_persisted(&self) -> &ObjectSet {
        &self.new_user_persisted
    }

    pub fn response_messages_persisted(&self) -> &ObjectSet {
        &self.new_response_persisted
    }

    pub fn context_messages_persisted(&self) -> &ObjectSet {
        &self.user_context_persisted
    }

    pub fn source_checker(&self) -> SourceChecker {
        let collect = |set: &ObjectSet| set.iter().map(|message| message.id.clone()).collect();
        SourceChecker {
            memory: collect(&self.memory),
            input: collect(&self.new_user),
            output: collect(&self.new_response),
            context: collect(&self.user_context),
        }
    }

    pub fn is_new_message(&self, id: &str) -> bool {
        self.new_user.iter().any(|message| message.id == id)
            || self.new_response.iter().any(|message| message.id == id)
    }

    pub fn serialize_source_tracking(&self) -> Map<String, Value> {
        let sets: [(&str, &ObjectSet); 8] = [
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
                let ids = set
                    .iter()
                    .map(|message| Value::String(message.id.clone()))
                    .collect();
                (key.to_owned(), Value::Array(ids))
            })
            .collect()
    }

    pub fn deserialize_source_tracking(
        &mut self,
        state: &Map<String, Value>,
        messages: &[TrackedMessage],
    ) -> Result<(), String> {
        let restore = |name: &str| restore_set(state, name, messages);
        self.memory = restore("memoryMessages")?;
        self.new_user = restore("newUserMessages")?;
        self.new_response = restore("newResponseMessages")?;
        self.user_context = restore("userContextMessages")?;
        self.memory_persisted = restore("memoryMessagesPersisted")?;
        self.new_user_persisted = restore("newUserMessagesPersisted")?;
        self.new_response_persisted = restore("newResponseMessagesPersisted")?;
        self.user_context_persisted = restore("userContextMessagesPersisted")?;
        Ok(())
    }
}

fn restore_set(
    state: &Map<String, Value>,
    name: &str,
    messages: &[TrackedMessage],
) -> Result<ObjectSet, String> {
    let ids = state
        .get(name)
        .and_then(Value::as_array)
        .ok_or_else(|| format!("{name} is not an array"))?;
    let mut set = ObjectSet::default();
    for id in ids {
        let found = id
            .as_str()
            .and_then(|id| messages.iter().find(|message| message.id == id));
        if let Some(message) = found {
            set.insert(message);
        }
    }
    Ok(set)
}
