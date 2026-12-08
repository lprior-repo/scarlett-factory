//! Result of `swapBufferedToActive` (`@mastra/pg` `dist/index.js:16016-16125`). The dist returns
//! an object whose keys depend on the path taken: `emptyResult` has no `observations`,
//! `perChunk`, `suggestedContinuation` or `currentTask`, and `retired` only when superseded.

use serde_json::Value;

/// One activated chunk (`perChunk`, `dist/index.js:16114-16121`). A field the dist copies from
/// the stored chunk keeps its JSON value, `null` included; `None` is an absent key.
#[derive(Clone, Debug, PartialEq)]
pub struct PerChunk {
    pub cycle_id: String,
    pub message_tokens: Value,
    pub observation_tokens: Option<Value>,
    pub message_count: usize,
    pub observations: Option<Value>,
}

/// The fields only a successful activation returns.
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
    /// `retired: true` is present only when the record is superseded.
    pub retired: bool,
    /// `None` for `emptyResult` (nothing activated, or the record is retired).
    pub activated: Option<Activated>,
}

impl SwapResult {
    /// `emptyResult` (`dist/index.js:16008-16015`).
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

    /// `{ ...emptyResult, retired: true }` (`dist/index.js:16016-16018`).
    pub(crate) fn retired() -> Self {
        Self {
            retired: true,
            ..Self::empty()
        }
    }
}
