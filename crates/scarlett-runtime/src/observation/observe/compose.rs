use std::collections::HashSet;

use crate::memory::om::buffering::max_message_timestamp_ms;
use crate::memory::om::message::OmMessage;
use crate::memory::om::observation_groups::ObservationGroup;
use crate::memory::om::tokens::estimate_token_count;
use serde_json::Value;

use super::commit::Composed;
use super::js_text::{f64_from_i64, f64_from_u64};
use super::observer_output::{ExtractedValues, ExtractionFailure, ParsedObserverOutput};
use super::thread_metadata::{ExtractorSlot, iso_timestamp};
use super::thread_tag::{ObservationScope, create_observation_group, wrap_observations};

const MAX_DATE_MS: i64 = 8_640_000_000_000_000;

pub struct ComposeInput<'a, 'e> {
    pub output: ParsedObserverOutput,
    pub observer_extractors: Option<&'e [ExtractorSlot<'e>]>,
    pub existing_observations: Option<&'a str>,
    pub base_observed_message_ids: Option<Value>,
    pub thread_id: &'a str,
    pub messages: &'a [OmMessage],
    pub scope: ObservationScope,
    pub retrieval: bool,
    pub obscure_thread_ids: bool,
    pub anchor_id: &'a str,
    pub now_ms: i64,
}

#[derive(Debug)]
pub struct ProcessedObservations<'a> {
    pub composed: Composed,
    pub cycle_observation_tokens: u64,
    pub new_observation_group: Option<ObservationGroup>,
    pub last_observed_at_iso: String,
    pub suggested_continuation: Option<String>,
    pub current_task: Option<String>,
    pub thread_title: Option<String>,
    pub extracted_values: ExtractedValues,
    pub extraction_failures: Vec<ExtractionFailure>,
    pub extractors: Option<&'a [ExtractorSlot<'a>]>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ComposeError {
    #[error("cannot compose observations for zero messages")]
    NoMessages,
    #[error("observed-at time is outside the Date range")]
    InvalidTimestamp,
    #[error("message part type is not a string")]
    NonStringPartType,
}

pub fn compose<'e>(input: ComposeInput<'_, 'e>) -> Result<ProcessedObservations<'e>, ComposeError> {
    let ComposeInput {
        output,
        observer_extractors,
        existing_observations,
        base_observed_message_ids,
        thread_id,
        messages,
        scope,
        retrieval,
        obscure_thread_ids,
        anchor_id,
        now_ms,
    } = input;
    let ParsedObserverOutput {
        observations: cycle_observations,
        current_task,
        suggested_continuation,
        thread_title,
        extracted_values,
        extraction_failures,
        degenerate: _,
    } = output;

    let created: Vec<Option<i64>> = messages
        .iter()
        .map(|message| message.created_at_ms.filter(|ms| ms.abs() <= MAX_DATE_MS))
        .collect();
    let last_observed_ms = max_message_timestamp_ms(&created, now_ms);

    let range = build_message_range(messages)?;
    let group = create_observation_group(retrieval, scope, &cycle_observations, &range, anchor_id);
    if last_observed_ms.abs() > MAX_DATE_MS {
        return Err(ComposeError::InvalidTimestamp);
    }
    let last_observed_at_iso =
        iso_timestamp(f64_from_i64(last_observed_ms)).ok_or(ComposeError::InvalidTimestamp)?;

    let observations = wrap_observations(
        &cycle_observations,
        existing_observations,
        thread_id,
        Some(&last_observed_at_iso),
        group.as_ref(),
        scope,
        obscure_thread_ids,
    );
    let observation_tokens = count_string(&observations);
    let cycle_observation_tokens = count_string(&cycle_observations);
    let observed_message_ids = observed_message_ids(base_observed_message_ids, messages);

    Ok(ProcessedObservations {
        composed: Composed {
            observations,
            observation_tokens: f64_from_u64(observation_tokens),
            last_observed_at_ms: last_observed_ms,
            observed_message_ids,
        },
        cycle_observation_tokens,
        new_observation_group: group,
        last_observed_at_iso,
        suggested_continuation,
        current_task,
        thread_title,
        extracted_values,
        extraction_failures,
        extractors: observer_extractors,
    })
}

fn count_string(text: &str) -> u64 {
    if text.is_empty() {
        0
    } else {
        estimate_token_count(text)
    }
}

fn observed_message_ids(base: Option<Value>, messages: &[OmMessage]) -> Value {
    let existing = match base {
        Some(Value::Array(items)) => items,
        _ => Vec::new(),
    };
    let mut seen = HashSet::new();
    let mut ids = Vec::with_capacity(existing.len() + messages.len());
    for item in existing {
        if set_key(&item).is_some_and(|key| !seen.insert(key)) {
            continue;
        }
        ids.push(item);
    }
    for message in messages {
        if seen.insert(SetKey::Str(message.id.clone())) {
            ids.push(Value::String(message.id.clone()));
        }
    }
    Value::Array(ids)
}

#[derive(PartialEq, Eq, Hash)]
enum SetKey {
    Null,
    Bool(bool),
    Num(u64),
    Str(String),
}

fn set_key(value: &Value) -> Option<SetKey> {
    match value {
        Value::Null => Some(SetKey::Null),
        Value::Bool(flag) => Some(SetKey::Bool(*flag)),
        Value::Number(number) => number
            .as_f64()
            .map(|float| SetKey::Num(if float == 0.0 { 0 } else { float.to_bits() })),
        Value::String(text) => Some(SetKey::Str(text.clone())),
        Value::Array(_) | Value::Object(_) => None,
    }
}

pub fn build_message_range(messages: &[OmMessage]) -> Result<String, ComposeError> {
    let mut first = None;
    for message in messages {
        if message_has_visible_content(message)? {
            first = Some(message);
            break;
        }
    }
    let first = first
        .or_else(|| messages.first())
        .ok_or(ComposeError::NoMessages)?;
    let mut last = None;
    for message in messages.iter().rev() {
        if message_has_visible_content(message)? {
            last = Some(message);
            break;
        }
    }
    let last = last
        .or_else(|| messages.last())
        .ok_or(ComposeError::NoMessages)?;
    Ok(format!("{}:{}", first.id, last.id))
}

pub fn message_has_visible_content(message: &OmMessage) -> Result<bool, ComposeError> {
    let content = &message.content;
    if let Some(Value::Array(parts)) = field(content, "parts") {
        for part in parts {
            let Some(kind) = field(part, "type") else {
                continue;
            };
            let kind = match kind {
                Value::String(kind) if !kind.is_empty() => kind,
                Value::String(_) | Value::Null => continue,
                _ => return Err(ComposeError::NonStringPartType),
            };
            if !kind.starts_with("data-") && kind != "step-start" {
                return Ok(true);
            }
        }
        return Ok(false);
    }
    Ok(field(content, "content")
        .and_then(crate::non_empty_str)
        .is_some())
}

fn field<'v>(value: &'v Value, key: &str) -> Option<&'v Value> {
    value.as_object().and_then(|object| object.get(key))
}
