//! One `mastra_observational_memory` row, shaped as `@mastra/pg` returns it from `parseOMRow`
//! (`dist/index.js:15306-15341`). Timestamps are epoch milliseconds; JSON columns stay `Value`.

use std::borrow::Cow;

use serde_json::Value;

#[derive(Clone, Debug, PartialEq)]
pub struct ObservationalMemoryRecord {
    pub id: String,
    pub scope: String,
    pub thread_id: Option<String>,
    pub resource_id: String,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
    pub last_observed_at_ms: Option<i64>,
    pub origin_type: String,
    pub generation_count: i64,
    pub active_observations: String,
    /// `bufferedObservationChunks`: a JSON array of chunk objects, or absent.
    pub buffered_observation_chunks: Option<Value>,
    pub buffered_observations: Option<String>,
    pub buffered_observation_tokens: Option<i64>,
    pub buffered_reflection: Option<String>,
    pub buffered_reflection_tokens: Option<i64>,
    pub buffered_reflection_input_tokens: Option<i64>,
    pub reflected_observation_line_count: Option<i64>,
    pub total_tokens_observed: i64,
    pub observation_token_count: i64,
    pub pending_message_tokens: i64,
    pub is_reflecting: bool,
    pub is_observing: bool,
    pub is_buffering_observation: bool,
    pub is_buffering_reflection: bool,
    pub last_buffered_at_tokens: i64,
    pub last_buffered_at_time_ms: Option<i64>,
    /// Parsed `config` (JSON text in the table); carries `_overrides` for per-record thresholds.
    pub config: Value,
    pub metadata: Option<Value>,
    pub observed_message_ids: Option<Value>,
    pub observed_timezone: Option<String>,
    pub superseded_by: Option<String>,
}

impl ObservationalMemoryRecord {
    /// `getBufferedChunks(record)` (`dist/src-CHDmfrJu.js:30845`): an array is used as-is, a string
    /// is parsed as JSON (an unparseable or non-array string yields no chunks), anything else is
    /// empty.
    pub fn buffered_chunks(&self) -> Cow<'_, [Value]> {
        match self.buffered_observation_chunks.as_ref() {
            Some(Value::Array(chunks)) => Cow::Borrowed(chunks.as_slice()),
            Some(Value::String(text)) => match serde_json::from_str::<Value>(text) {
                Ok(Value::Array(chunks)) => Cow::Owned(chunks),
                _ => Cow::Borrowed(&[]),
            },
            _ => Cow::Borrowed(&[]),
        }
    }
}
