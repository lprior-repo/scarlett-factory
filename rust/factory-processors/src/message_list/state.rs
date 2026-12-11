//! `MessageStateManager` from `agent/message-list/state/MessageStateManager.ts`.
//!
//! The dist's sets hold message objects and compare them by JS identity. Two distinct messages
//! with one id are two entries, and `removeMessage` drops only the object it is given. Rust has
//! no object identity, so each message object carries an `ObjectKey` minted by the caller, and
//! every later operation on that object reuses the key. Sets keep insertion order, which is the
//! order `serializeSourceTracking` emits. Id checks (`createSourceChecker`, `isNewMessage`)
//! compare ids, as the dist does.

use std::collections::HashSet;

use super::types::MessageSource;
use serde_json::{Map, Value};

/// Stands in for the JS object identity that the dist's `Set`s key on.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ObjectKey(pub u64);

/// A message object as the state manager sees it: its identity, and the `id` the dist reads for
/// serialization and id checks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrackedMessage {
    pub key: ObjectKey,
    pub id: String,
}

/// Insertion-ordered set of message objects keyed by identity, matching JS `Set` semantics:
/// re-adding an object keeps its position, and removal targets one object.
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
    /// `addToSource`. `System` is not a tracked source in the dist and throws there.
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
                // The dist interpolates the message object, and a message object stringifies as this.
                return Err("Missing message source for message [object Object]".to_owned());
            }
        }
        Ok(())
    }

    /// `removeMessage`: drops this object from every live set, keeping persisted tracking.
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

    /// `clearAll`: user, response and context. Memory is left alone, as in the dist.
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

    /// `createSourceChecker`: a snapshot, so later mutations do not change its answers.
    pub fn source_checker(&self) -> SourceChecker {
        let collect = |set: &ObjectSet| set.iter().map(|message| message.id.clone()).collect();
        SourceChecker {
            memory: collect(&self.memory),
            input: collect(&self.new_user),
            output: collect(&self.new_response),
            context: collect(&self.user_context),
        }
    }

    /// `isNewMessage` by id: true when the id is an unsaved user or response message.
    pub fn is_new_message(&self, id: &str) -> bool {
        self.new_user.iter().any(|message| message.id == id)
            || self.new_response.iter().any(|message| message.id == id)
    }

    /// `serializeSourceTracking`: the eight sets as id arrays, in dist key order.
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

    /// `deserializeSourceTracking`: rebuilds the eight sets from id arrays. An id resolves to the
    /// first message with that id, ids with no match are dropped, and each object is kept once.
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

/// One dist `deserializeSet`: `messages.find` per id, then `filter(Boolean)`.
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
