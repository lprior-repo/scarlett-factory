//! Port of `session/thread-session-stamp.js`: the setting written onto each
//! thread a session creates.

pub const STAMP_KEY: &str = "factorySessionId";

/// A thread-setting write tying a new thread to its session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StampWrite {
    pub thread_id: String,
    pub key: &'static str,
    pub value: String,
}

/// Returns the stamp for a `thread_created` event; every other event writes nothing.
pub fn stamp_for_event(event_type: &str, thread_id: &str, session_id: &str) -> Option<StampWrite> {
    (event_type == "thread_created").then(|| StampWrite {
        thread_id: thread_id.to_owned(),
        key: STAMP_KEY,
        value: session_id.to_owned(),
    })
}
