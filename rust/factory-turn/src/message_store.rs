//! Message writes the source-control route makes into a thread's memory, and
//! the store trait they go through. Ports `markOwnerChange` in
//! `@mastra/factory`'s `routes/source-control-sessions.js` and the signal
//! message shape `@mastra/core` builds for it (`signalToDBMessage`).

use serde_json::{Value, json};

use crate::FactoryError;

/// The memory store's write surface. The original calls
/// `memory.saveMessages({ messages })`; `messages` holds the storage-form
/// messages in order. The Postgres adapter lives outside this crate.
pub trait MessageStore {
    fn save_messages(&self, messages: &[Value]) -> Result<(), FactoryError>;
}

/// The thread a signal is written to: its id and the resource it belongs to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SignalThread {
    pub id: String,
    pub resource_id: String,
}

/// The person a signal is attributed to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Author {
    pub id: String,
    pub name: Option<String>,
}

/// The tag the owner-change signal is stored under.
pub const SESSION_OWNER_SIGNAL_TAG: &str = "factory-session-owner";

/// Builds the storage-form message for one owner-change signal. `id` and
/// `created_at` (ISO-8601) are supplied by the caller, which keeps the output
/// deterministic; the original draws a UUID and `new Date()`.
fn owner_change_message(
    thread: &SignalThread,
    author: &Author,
    id: &str,
    created_at: &str,
) -> Value {
    // The original falls back to this text when the author has no name.
    let text = format!(
        "{} took ownership",
        author.name.as_deref().unwrap_or("A teammate")
    );
    // The original spreads the author object as given, so an unnamed author has no `name` key.
    let mut author_json = json!({ "id": author.id });
    if let (Some(name), Some(object)) = (&author.name, author_json.as_object_mut()) {
        object.insert("name".to_owned(), json!(name));
    }
    json!({
        "id": id,
        "role": "signal",
        "createdAt": created_at,
        "threadId": thread.id,
        "resourceId": thread.resource_id,
        "type": SESSION_OWNER_SIGNAL_TAG,
        "content": {
            "format": 2,
            "parts": [{ "type": "text", "text": text }],
            "metadata": {
                "signal": {
                    "id": id,
                    "type": "reactive",
                    "tagName": SESSION_OWNER_SIGNAL_TAG,
                    "createdAt": created_at,
                    "author": author_json,
                }
            }
        }
    })
}

/// Writes one owner-change signal per thread in a single `save_messages`
/// call. Does nothing when the session has no threads, as the original does.
/// `next_id` yields one fresh message id per thread.
pub fn mark_owner_change(
    store: &dyn MessageStore,
    threads: &[SignalThread],
    author: &Author,
    mut next_id: impl FnMut() -> String,
    created_at: &str,
) -> Result<(), FactoryError> {
    if threads.is_empty() {
        return Ok(());
    }
    let messages: Vec<Value> = threads
        .iter()
        .map(|thread| owner_change_message(thread, author, &next_id(), created_at))
        .collect();
    store.save_messages(&messages)
}
