use std::collections::HashMap;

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
    let author_name = match &author.name {
        Some(name) => name.as_str(),
        None => "A teammate",
    };
    let text = format!("{author_name} took ownership");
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
    let mut messages = Vec::with_capacity(threads.len());
    let mut message_ids = HashMap::with_capacity(threads.len());
    for thread in threads {
        let id = next_id();
        let message = owner_change_message(thread, author, &id, created_at);
        if let Some(previous) = message_ids.get(&id) {
            match messages.get(*previous) {
                Some(previous_message) if previous_message == &message => continue,
                Some(_) | None => {
                    return Err(FactoryError::new(format!(
                        "duplicate durable owner message id {id} has conflicting content"
                    )));
                }
            }
        }
        message_ids.insert(id, messages.len());
        messages.push(message);
    }
    store.save_messages(&messages)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repeated_owner_signal_id_rejects_conflicting_durable_message() {
        #[derive(Default)]
        struct Recording(std::cell::RefCell<Vec<Value>>);
        impl MessageStore for Recording {
            fn save_messages(&self, messages: &[Value]) -> Result<(), FactoryError> {
                self.0.borrow_mut().extend_from_slice(messages);
                Ok(())
            }
        }
        let store = Recording::default();
        let threads = [
            SignalThread {
                id: "s1".to_owned(),
                resource_id: "p1".to_owned(),
            },
            SignalThread {
                id: "s2".to_owned(),
                resource_id: "p1".to_owned(),
            },
        ];
        let error = mark_owner_change(
            &store,
            &threads,
            &Author {
                id: "local".to_owned(),
                name: None,
            },
            || "same-id".to_owned(),
            "2026-12-19T00:00:00.000Z",
        )
        .unwrap_err();
        assert_eq!(
            error.to_string(),
            "duplicate durable owner message id same-id has conflicting content"
        );
        assert!(store.0.borrow().is_empty());
    }

    #[test]
    fn exact_owner_message_replay_is_saved_once() {
        #[derive(Default)]
        struct Recording(std::cell::RefCell<Vec<Value>>);
        impl MessageStore for Recording {
            fn save_messages(&self, messages: &[Value]) -> Result<(), FactoryError> {
                self.0.borrow_mut().extend_from_slice(messages);
                Ok(())
            }
        }
        let store = Recording::default();
        let thread = SignalThread {
            id: "s1".to_owned(),
            resource_id: "p1".to_owned(),
        };
        mark_owner_change(
            &store,
            &[thread.clone(), thread],
            &Author {
                id: "local".to_owned(),
                name: None,
            },
            || "same-id".to_owned(),
            "2026-12-19T00:00:00.000Z",
        )
        .unwrap();
        assert_eq!(store.0.borrow().len(), 1);
    }

    #[test]
    fn owner_signal_with_nameless_author_matches_production_shape() {
        // The server caller (write_owner_signals) always passes Author { name: None }.
        #[derive(Default)]
        struct Recording(std::cell::RefCell<Vec<Value>>);
        impl MessageStore for Recording {
            fn save_messages(&self, messages: &[Value]) -> Result<(), FactoryError> {
                self.0.borrow_mut().extend_from_slice(messages);
                Ok(())
            }
        }
        let store = Recording::default();
        mark_owner_change(
            &store,
            &[SignalThread {
                id: "s1".to_owned(),
                resource_id: "p1".to_owned(),
            }],
            &Author {
                id: "local".to_owned(),
                name: None,
            },
            || "u1".to_owned(),
            "2026-12-19T00:00:00.000Z",
        )
        .unwrap();
        let saved = store.0.borrow();
        let message = &saved[0];
        assert_eq!(message["id"], "u1");
        assert_eq!(
            message["content"]["metadata"]["signal"]["id"],
            message["id"]
        );
        assert_eq!(
            message["content"]["metadata"]["signal"]["createdAt"],
            message["createdAt"]
        );
        assert_eq!(
            message["content"]["metadata"]["signal"]["author"]["id"],
            "local"
        );
        assert!(
            message["content"]["metadata"]["signal"]["author"]
                .get("name")
                .is_none()
        );
        assert_eq!(
            message["content"]["parts"][0]["text"],
            "A teammate took ownership"
        );
    }
}
