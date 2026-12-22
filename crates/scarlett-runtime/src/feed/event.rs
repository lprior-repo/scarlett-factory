use serde_json::Value;

#[derive(Debug, Clone, PartialEq)]
pub struct Event {
    pub event_type: String,
    pub run_id: Option<String>,
    pub data: Option<Value>,
}
