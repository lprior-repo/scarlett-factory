pub const STAMP_KEY: &str = "factorySessionId";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StampWrite {
    pub thread_id: String,
    pub key: &'static str,
    pub value: String,
}

pub fn stamp_for_event(event_type: &str, thread_id: &str, session_id: &str) -> Option<StampWrite> {
    (event_type == "thread_created").then(|| StampWrite {
        thread_id: thread_id.to_owned(),
        key: STAMP_KEY,
        value: session_id.to_owned(),
    })
}
