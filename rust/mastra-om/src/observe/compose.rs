//! Composes one observer cycle's observations onto the record's existing observations.
//!
//! Port of `SyncObservationStrategy.prototype.compose` (`@mastra/memory`
//! `dist/src-CHDmfrJu.js:34497`) with `buildMessageRange` (`:37946`),
//! `messageHasVisibleContent` (`:37933`), `getMaxMessageTimestamp` (`:33972`) and
//! `countString` (`:29455`). Persisting the composed result is not done here.

use std::collections::HashSet;

use mastra_memory::js::truthy;
use mastra_memory::om::buffering::max_message_timestamp_ms;
use mastra_memory::om::message::OmMessage;
use mastra_memory::om::observation_groups::ObservationGroup;
use mastra_memory::om::tokens::estimate_token_count;
use serde_json::Value;

use super::commit::Composed;
use super::observer_output::{ExtractedValues, ExtractionFailure, ParsedObserverOutput};
use super::thread_metadata::{ExtractorSlot, iso_timestamp};
use super::thread_tag::{ObservationScope, create_observation_group, wrap_observations};

/// The `Date` time clip: outside ±8.64e15 ms `new Date(t)` is invalid, and `toISOString` throws.
const MAX_DATE_MS: i64 = 8_640_000_000_000_000;

/// One observer cycle to compose onto a record's observations.
pub struct ComposeInput<'a> {
    pub output: ParsedObserverOutput,
    /// `output.extractors` in the dist: the observer call's resolved extractor list, which
    /// `persist` prefers over the config list. `None` is JS `undefined`.
    pub observer_extractors: Option<&'a [ExtractorSlot<'a>]>,
    pub existing_observations: Option<&'a str>,
    /// `baseRecord.observedMessageIds`; `None` when the record has none.
    pub base_observed_message_ids: Option<Value>,
    pub thread_id: &'a str,
    pub messages: &'a [OmMessage],
    pub scope: ObservationScope,
    pub retrieval: bool,
    pub obscure_thread_ids: bool,
    /// The group id. The dist draws a random one; the caller supplies it.
    pub anchor_id: &'a str,
    /// The time used when no message has a usable `createdAt`.
    pub now_ms: i64,
}

/// The output of `compose`: what one cycle wants written, plus what `persist` needs next.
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
    /// `processed.extractors`, passed through unchanged from `ComposeInput::observer_extractors`.
    pub extractors: Option<&'a [ExtractorSlot<'a>]>,
}

/// Failures the dist raises as thrown errors.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ComposeError {
    /// `buildMessageRange` reads `first.id` of an empty list.
    #[error("cannot compose observations for zero messages")]
    NoMessages,
    /// `toISOString` on an invalid date.
    #[error("observed-at time is outside the Date range")]
    InvalidTimestamp,
    /// `part.type.startsWith` on a truthy non-string type.
    #[error("message part type is not a string")]
    NonStringPartType,
}

pub fn compose<'a>(input: ComposeInput<'a>) -> Result<ProcessedObservations<'a>, ComposeError> {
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

    // `getMaxMessageTimestamp`: `new Date(createdAt)` is NaN outside the clip, and NaN never wins.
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
        iso_timestamp(last_observed_ms as f64).ok_or(ComposeError::InvalidTimestamp)?;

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
            observation_tokens: observation_tokens as f64,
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

/// `countString`: the token estimate of a string, 0 when it is empty.
fn count_string(text: &str) -> u64 {
    if text.is_empty() {
        0
    } else {
        estimate_token_count(text)
    }
}

/// `[...new Set([...existingIds, ...messageIds])]`, where `existingIds` is the record's array or
/// empty. A JS `Set` dedupes strings, numbers, booleans and null by value, and arrays and objects
/// by identity, which parsed JSON never shares, so those always stay.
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
    /// The `f64` bits, with `-0` folded to `0` as SameValueZero does.
    Num(u64),
    Str(String),
}

/// `None` for arrays and objects, which a `Set` keeps by identity.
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

/// `buildMessageRange`: `first:last` over the messages with visible content, falling back to the
/// first and last message when none has any.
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

/// `messageHasVisibleContent`: a parts array needs one part whose truthy `type` is not `data-*` or
/// `step-start`; otherwise the content needs a truthy `content` field.
pub fn message_has_visible_content(message: &OmMessage) -> Result<bool, ComposeError> {
    let content = &message.content;
    if let Some(Value::Array(parts)) = field(content, "parts") {
        for part in parts {
            let Some(kind) = field(part, "type") else {
                continue;
            };
            if !truthy(Some(kind)) {
                continue;
            }
            let Value::String(kind) = kind else {
                return Err(ComposeError::NonStringPartType);
            };
            if !kind.starts_with("data-") && kind != "step-start" {
                return Ok(true);
            }
        }
        return Ok(false);
    }
    Ok(truthy(field(content, "content")))
}

/// `value?.[key]` for an object; `None` for anything else, as JS yields `undefined`.
fn field<'v>(value: &'v Value, key: &str) -> Option<&'v Value> {
    value.as_object().and_then(|object| object.get(key))
}
