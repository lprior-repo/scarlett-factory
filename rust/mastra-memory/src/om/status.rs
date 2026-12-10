//! The `data-om-status` part Mastra streams before each step (`emitProgress`,
//! `dist/src-CHDmfrJu.js:39681-39745`), and `calculateProjectedMessageRemoval` (`:33741-33774`).
//!
//! The caller supplies the values `getStatus` derives from config and buffering state
//! (`threshold`, `effectiveObservationTokensThreshold`, `bufferActivation`, the message-token
//! budget); this module only shapes the payload from them and the record.

use serde_json::{Map, Number, Value, json};

use super::error::OmError;
use super::record::ObservationalMemoryRecord;
use super::thresholds::resolve_retention_floor;

/// Config- and buffering-derived inputs to the status part.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StatusInput {
    /// `pendingTokens`: the unobserved-message count plus other-thread context, floored at zero.
    pub pending_tokens: i64,
    /// `threshold` from `calculateDynamicThreshold`.
    pub threshold: f64,
    /// `effectiveObservationTokensThreshold`.
    pub effective_observation_threshold: f64,
    /// `record.observationTokenCount`, which `getStatus` reads as the current observation tokens.
    pub current_observation_tokens: i64,
    /// `observationConfig.bufferActivation ?? 1`.
    pub buffer_activation: f64,
    /// `getMaxThreshold(getEffectiveMessageTokens(record))`.
    pub message_tokens_max: f64,
}

/// `calculateProjectedMessageRemoval`. Returns the number of message tokens the buffered chunks
/// would remove when activated.
pub fn projected_message_removal(
    chunks: &[Value],
    buffer_activation: f64,
    message_tokens_threshold: f64,
    current_pending_tokens: i64,
) -> Result<f64, OmError> {
    if chunks.is_empty() {
        return Ok(0.0);
    }
    let retention_floor = resolve_retention_floor(buffer_activation, message_tokens_threshold);
    let target = (current_pending_tokens as f64 - retention_floor).max(0.0);
    if target == 0.0 {
        return Ok(0.0);
    }

    let mut cumulative = 0.0;
    let mut best_over_boundary = 0usize;
    let mut best_over_tokens = 0.0;
    let mut best_under_boundary = 0usize;
    let mut best_under_tokens = 0.0;
    for (index, chunk) in chunks.iter().enumerate() {
        cumulative += chunk_number(chunk, "messageTokens")?;
        let boundary = index + 1;
        if cumulative >= target {
            if best_over_boundary == 0 || cumulative < best_over_tokens {
                best_over_boundary = boundary;
                best_over_tokens = cumulative;
            }
        } else if cumulative > best_under_tokens {
            best_under_boundary = boundary;
            best_under_tokens = cumulative;
        }
    }

    let max_overshoot = retention_floor * 0.95;
    let overshoot = best_over_tokens - target;
    let remaining_after_over = current_pending_tokens as f64 - best_over_tokens;
    let remaining_after_under = current_pending_tokens as f64 - best_under_tokens;
    let min_remaining = 1000f64.min(retention_floor);
    let boundary_tokens = if best_over_boundary > 0
        && overshoot <= max_overshoot
        && remaining_after_over >= min_remaining
    {
        best_over_tokens
    } else if best_under_boundary > 0 && remaining_after_under >= min_remaining {
        best_under_tokens
    } else if best_over_boundary > 0 {
        best_over_tokens
    } else {
        return chunk_number(&chunks[0], "messageTokens");
    };
    Ok(boundary_tokens)
}

/// Builds the `data-om-status` part for one step.
///
/// `thread_id` is the `threadId` option; `None` leaves the key out, as `JSON.stringify` omits an
/// `undefined` member.
pub fn om_status_part(
    record: &ObservationalMemoryRecord,
    thread_id: Option<&str>,
    step_number: i64,
    input: &StatusInput,
) -> Result<Value, OmError> {
    let chunks = record.buffered_chunks();
    let mut buffered_observation_tokens = 0.0;
    let mut raw_buffered_message_tokens = 0.0;
    for chunk in chunks.iter() {
        buffered_observation_tokens += chunk_number(chunk, "tokenCount")?;
        raw_buffered_message_tokens += chunk_number(chunk, "messageTokens")?;
    }
    let buffered_message_tokens = raw_buffered_message_tokens.min(input.pending_tokens as f64);
    let projected = projected_message_removal(
        &chunks,
        input.buffer_activation,
        input.message_tokens_max,
        input.pending_tokens,
    )?;

    let observation_status = if record.is_buffering_observation {
        "running"
    } else if !chunks.is_empty() {
        "complete"
    } else {
        "idle"
    };
    let reflection_status = if record.is_buffering_reflection {
        "running"
    } else if record
        .buffered_reflection
        .as_deref()
        .is_some_and(|text| !text.is_empty())
    {
        "complete"
    } else {
        "idle"
    };

    let mut root = Map::new();
    root.insert("type".to_owned(), json!("data-om-status"));
    let windows = json!({
        "active": {
            "messages": {
                "tokens": input.pending_tokens,
                "threshold": js_number(input.threshold),
            },
            "observations": {
                "tokens": input.current_observation_tokens,
                "threshold": js_number(input.effective_observation_threshold),
            },
        },
        "buffered": {
            "observations": {
                "chunks": chunks.len(),
                "messageTokens": js_number(buffered_message_tokens),
                "projectedMessageRemoval": js_number(projected),
                "observationTokens": js_number(buffered_observation_tokens),
                "status": observation_status,
            },
            "reflection": {
                "inputObservationTokens": record.buffered_reflection_input_tokens.unwrap_or(0),
                "observationTokens": record.buffered_reflection_tokens.unwrap_or(0),
                "status": reflection_status,
            },
        },
    });
    // `JSON.stringify` drops an `undefined` threadId, so the key is omitted rather than null.
    let mut data = Map::new();
    data.insert("windows".to_owned(), windows);
    data.insert("recordId".to_owned(), json!(record.id));
    if let Some(thread) = thread_id {
        data.insert("threadId".to_owned(), json!(thread));
    }
    data.insert("stepNumber".to_owned(), json!(step_number));
    data.insert("generationCount".to_owned(), json!(record.generation_count));

    root.insert("data".to_owned(), Value::Object(data));
    root.insert("transient".to_owned(), json!(true));
    Ok(Value::Object(root))
}

/// A chunk field read as `chunk.field ?? 0`: missing or `null` is zero, a number is itself.
fn chunk_number(chunk: &Value, field: &'static str) -> Result<f64, OmError> {
    match chunk.get(field) {
        None | Some(Value::Null) => Ok(0.0),
        Some(Value::Number(number)) => number.as_f64().ok_or(OmError::InvalidField(field)),
        Some(_) => Err(OmError::InvalidField(field)),
    }
}

/// A JavaScript number as JSON. An integral value prints without a fraction, as `JSON.stringify`
/// does; a non-finite value becomes `null`.
fn js_number(value: f64) -> Value {
    if value.is_finite() && value.fract() == 0.0 && value.abs() <= 9_007_199_254_740_991.0 {
        return json!(value as i64);
    }
    Number::from_f64(value).map_or(Value::Null, Value::Number)
}
