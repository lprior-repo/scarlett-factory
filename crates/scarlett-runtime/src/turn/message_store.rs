use serde_json::{Value, json};

use crate::turn::FactoryError;

pub trait MessageStore {
    fn save_messages(&self, messages: &[Value]) -> Result<(), FactoryError>;
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SignalThread {
    pub id: String,
    pub resource_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Author {
    pub id: String,
    pub name: Option<String>,
}

pub const SESSION_OWNER_SIGNAL_TAG: &str = "factory-session-owner";

fn owner_change_message(
    thread: &SignalThread,
    author: &Author,
    id: &str,
    created_at: &str,
) -> Value {
    let text = format!(
        "{} took ownership",
        author.name.as_deref().unwrap_or("A teammate")
    );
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
