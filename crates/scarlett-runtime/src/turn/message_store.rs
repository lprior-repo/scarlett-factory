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

#[cfg(test)]
mod tests {
    use super::*;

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
