//! The envelope every pubsub message carries as far as Factory reads it.

use serde_json::Value;

/// One pubsub message. `run_id` is the publisher's origin (a replica id or a
/// project id, by topic); `data` is `None` when the publisher sent no payload.
/// Subscribers treat `None` and `Some(Value::Null)` alike where the original
/// used `event.data ?? {}`.
#[derive(Debug, Clone, PartialEq)]
pub struct Event {
    pub event_type: String,
    pub run_id: Option<String>,
    pub data: Option<Value>,
}
