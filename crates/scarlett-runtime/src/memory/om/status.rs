use serde_json::{Map, Number, Value, json};

use super::error::OmError;
use super::record::ObservationalMemoryRecord;
use super::thresholds::resolve_retention_floor;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StatusInput {
    pub pending_tokens: i64,
    pub threshold: f64,
    pub effective_observation_threshold: f64,
    pub current_observation_tokens: i64,
    pub buffer_activation: f64,
    pub message_tokens_max: f64,
}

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
        let Some(first) = chunks.first() else {
            return Ok(0.0);
        };
        return chunk_number(first, "messageTokens");
    };
    Ok(boundary_tokens)
}

fn buffered_totals(chunks: &[Value]) -> Result<(f64, f64), OmError> {
    let mut observation = 0.0;
    let mut message = 0.0;
    for chunk in chunks {
        observation += chunk_number(chunk, "tokenCount")?;
        message += chunk_number(chunk, "messageTokens")?;
    }
    Ok((observation, message))
}

fn observation_status(record: &ObservationalMemoryRecord, chunks: &[Value]) -> &'static str {
    if record.is_buffering_observation {
        "running"
    } else if chunks.is_empty() {
        "idle"
    } else {
        "complete"
    }
}

fn reflection_status(record: &ObservationalMemoryRecord) -> &'static str {
    if record.is_buffering_reflection {
        "running"
    } else if record
        .buffered_reflection
        .as_deref()
        .is_some_and(|text| !text.is_empty())
    {
        "complete"
    } else {
        "idle"
    }
}

fn status_windows(
    record: &ObservationalMemoryRecord,
    chunks: &[Value],
    input: &StatusInput,
    observation_tokens: f64,
    message_tokens: f64,
    projected: f64,
) -> Value {
    json!({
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
                "messageTokens": js_number(message_tokens),
                "projectedMessageRemoval": js_number(projected),
                "observationTokens": js_number(observation_tokens),
                "status": observation_status(record, chunks),
            },
            "reflection": {
                "inputObservationTokens": match record.buffered_reflection_input_tokens {
                    Some(value) => value,
                    None => 0,
                },
                "observationTokens": match record.buffered_reflection_tokens {
                    Some(value) => value,
                    None => 0,
                },
                "status": reflection_status(record),
            },
        },
    })
}

pub fn om_status_part(
    record: &ObservationalMemoryRecord,
    thread_id: Option<&str>,
    step_number: i64,
    input: &StatusInput,
) -> Result<Value, OmError> {
    let chunks = record.buffered_chunks();
    let (buffered_observation_tokens, raw_buffered_message_tokens) = buffered_totals(&chunks)?;
    let buffered_message_tokens = raw_buffered_message_tokens.min(input.pending_tokens as f64);
    let projected = projected_message_removal(
        &chunks,
        input.buffer_activation,
        input.message_tokens_max,
        input.pending_tokens,
    )?;
    let windows = status_windows(
        record,
        &chunks,
        input,
        buffered_observation_tokens,
        buffered_message_tokens,
        projected,
    );

    let mut root = Map::new();
    root.insert("type".to_owned(), json!("data-om-status"));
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

fn chunk_number(chunk: &Value, field: &'static str) -> Result<f64, OmError> {
    match chunk.get(field) {
        None | Some(Value::Null) => Ok(0.0),
        Some(Value::Number(number)) => number.as_f64().ok_or(OmError::InvalidField(field)),
        Some(_) => Err(OmError::InvalidField(field)),
    }
}

fn js_number(value: f64) -> Value {
    if value.is_finite() && value.fract() == 0.0 && value.abs() <= 9_007_199_254_740_991.0 {
        return json!(value as i64);
    }
    Number::from_f64(value).map_or(Value::Null, Value::Number)
}
