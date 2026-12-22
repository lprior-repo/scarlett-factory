use serde_json::Value;

#[derive(Clone, Debug, PartialEq)]
pub struct PerChunk {
    pub cycle_id: String,
    pub message_tokens: Value,
    pub observation_tokens: Option<Value>,
    pub message_count: usize,
    pub observations: Option<Value>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Activated {
    pub observations: String,
    pub per_chunk: Vec<PerChunk>,
    pub suggested_continuation: Option<Value>,
    pub current_task: Option<Value>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SwapResult {
    pub chunks_activated: usize,
    pub message_tokens_activated: f64,
    pub observation_tokens_activated: f64,
    pub messages_activated: usize,
    pub activated_cycle_ids: Vec<String>,
    pub activated_message_ids: Vec<String>,
    pub retired: bool,
    pub activated: Option<Activated>,
}

impl SwapResult {
    pub(crate) fn empty() -> Self {
        Self {
            chunks_activated: 0,
            message_tokens_activated: 0.0,
            observation_tokens_activated: 0.0,
            messages_activated: 0,
            activated_cycle_ids: Vec::new(),
            activated_message_ids: Vec::new(),
            retired: false,
            activated: None,
        }
    }

    pub(crate) fn retired() -> Self {
        Self {
            retired: true,
            ..Self::empty()
        }
    }
}
