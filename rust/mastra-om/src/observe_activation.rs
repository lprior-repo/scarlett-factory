//! Observe-side buffer activation: the trigger decision in `ObservationalMemory.activate`
//! (`@mastra/memory` `dist/src-CHDmfrJu.js:40130-40183`) and the message helpers it reads
//! (`getLastActivityFromMessages` 37961, `getLastModelFromMessages` 37982, `formatModelContext`
//! 37978, `didProviderChange` 33461, `parseComparableModelContext` 33453).

use std::cmp::Ordering;

use mastra_memory::om::message::OmMessage;
use serde_json::Value;

use crate::js_coerce::{JsTypeError, parts_of, to_number, truthy};
use crate::om_config::ResolvedOmConfig;
use crate::reflect::Trigger;
use crate::reflect::activation::{ModelContext, resolve_activation_ttl};

/// The inputs `activate` decides from. `threshold_status` is consulted only on the threshold
/// fallback, as the dist calls `getStatus` only there.
pub struct ActivationInput<'a> {
    pub config: &'a ResolvedOmConfig,
    /// `checkThreshold`: when false, buffered chunks activate with the `threshold` trigger.
    pub check_threshold: bool,
    /// `getBufferedChunks(record).length > 0`; without chunks there is nothing to activate.
    pub has_buffered_chunks: bool,
    /// `opts.currentModel`, the actor.
    pub actor: ModelContext<'a>,
    pub messages: &'a [OmMessage],
    pub now_ms: i64,
}

/// What `getLastActivityFromMessages` returned. A part's `createdAt` is returned raw, so it is
/// coerced only where the TTL subtracts it; the message's own `createdAt` is already a number.
pub enum LastActivity<'a> {
    Part(&'a Value),
    Message(f64),
}

/// `activate`'s trigger block. Returns the trigger to activate with, `None` to skip, or a
/// `TypeError` where the dist's helpers throw (the `activate` promise rejects).
/// Precedence: provider change, then TTL, then the pending-token threshold.
pub fn decide(
    input: &ActivationInput<'_>,
    threshold_status: impl FnOnce() -> (f64, f64),
) -> Result<Option<Trigger>, JsTypeError> {
    if !input.has_buffered_chunks {
        return Ok(None);
    }
    if !input.check_threshold {
        return Ok(Some(Trigger::Threshold));
    }
    let config = input.config;
    let ttl = resolve_activation_ttl(&config.activate_after_idle, input.actor);
    let ttl_expired = match (ttl, last_activity(input.messages)?) {
        (Some(ttl), Some(last)) => (input.now_ms as f64 - activity_ms(&last)?) >= ttl as f64,
        _ => false,
    };
    let actor_model = format_model_context(input.actor.provider, input.actor.model_id);
    let last_model = last_model(input.messages)?;
    if config.activate_on_provider_change
        && did_provider_change(actor_model.as_deref(), last_model.as_deref())
    {
        return Ok(Some(Trigger::ProviderChange));
    }
    if ttl_expired {
        return Ok(Some(Trigger::Ttl));
    }
    let (pending, threshold) = threshold_status();
    // The dist skips only on `pendingTokens < threshold`, so NaN activates.
    Ok((pending.partial_cmp(&threshold) != Some(Ordering::Less)).then_some(Trigger::Threshold))
}

/// The number `Date.now() - lastActivityAt` subtracts.
fn activity_ms(last: &LastActivity<'_>) -> Result<f64, JsTypeError> {
    match last {
        LastActivity::Part(raw) => to_number(raw),
        LastActivity::Message(ms) => Ok(*ms),
    }
}

/// `getLastActivityFromMessages`: the newest assistant message decides. Its last non-`data-*`
/// part with a `createdAt` other than `undefined` wins, even `null` or `NaN`; otherwise the
/// message's own `createdAt`, where 0 is falsy and absent.
pub fn last_activity(messages: &[OmMessage]) -> Result<Option<LastActivity<'_>>, JsTypeError> {
    let Some(message) = messages.iter().rev().find(|m| m.role == "assistant") else {
        return Ok(None);
    };
    let message_ms = || {
        message
            .created_at_ms
            .filter(|ms| *ms != 0)
            .map(|ms| LastActivity::Message(ms as f64))
    };
    if !truthy(&message.content) || message.content.is_string() {
        return Ok(message_ms());
    }
    let parts = parts_of(&message.content)?;
    for j in (0..parts.count()).rev() {
        let Some(part) = parts.get(j).filter(|part| truthy(part)) else {
            continue;
        };
        if part_type(part)?.is_some_and(|kind| kind.starts_with("data-")) {
            continue;
        }
        if let Some(created) = part.get("createdAt") {
            return Ok(Some(LastActivity::Part(created)));
        }
    }
    Ok(message_ms())
}

/// `part.type?.startsWith`: null or absent is not data; a non-string type throws when called.
fn part_type(part: &Value) -> Result<Option<&str>, JsTypeError> {
    match part.get("type") {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(kind)) => Ok(Some(kind)),
        Some(_) => Err(JsTypeError),
    }
}

/// `getLastModelFromMessages`: the newest assistant message's last non-empty `step-start` model,
/// else its metadata `provider/modelId`.
pub fn last_model(messages: &[OmMessage]) -> Result<Option<String>, JsTypeError> {
    for message in messages.iter().rev() {
        if message.role != "assistant" || !truthy(&message.content) || message.content.is_string() {
            continue;
        }
        let parts = parts_of(&message.content)?;
        for j in (0..parts.count()).rev() {
            let Some(part) = parts.get(j) else { continue };
            if part.get("type").and_then(Value::as_str) == Some("step-start")
                && let Some(model) = part.get("model").and_then(Value::as_str)
                && !model.is_empty()
            {
                return Ok(Some(model.to_owned()));
            }
        }
        let metadata = message.content.get("metadata");
        let provider = metadata
            .and_then(|m| m.get("provider"))
            .and_then(Value::as_str);
        let model_id = metadata
            .and_then(|m| m.get("modelId"))
            .and_then(Value::as_str);
        if let Some(model) = format_model_context(provider, model_id).filter(|m| !m.is_empty()) {
            return Ok(Some(model));
        }
    }
    Ok(None)
}

/// `formatModelContext`: `provider/modelId` when both are truthy, else the model id as given.
pub fn format_model_context(provider: Option<&str>, model_id: Option<&str>) -> Option<String> {
    match (provider.filter(|p| !p.is_empty()), model_id) {
        (Some(provider), Some(model)) if !model.is_empty() => Some(format!("{provider}/{model}")),
        _ => model_id.map(str::to_owned),
    }
}

/// `didProviderChange`: a different model id, or a different provider when both sides name one.
pub fn did_provider_change(actor_model: Option<&str>, last_model: Option<&str>) -> bool {
    let (Some(actor), Some(last)) = (actor_model, last_model) else {
        return false;
    };
    let (actor_provider, actor_id) = parse_comparable(actor);
    let (last_provider, last_id) = parse_comparable(last);
    if actor_id != last_id {
        return true;
    }
    match (actor_provider, last_provider) {
        (Some(a), Some(l)) => a != l,
        _ => false,
    }
}

/// `parseComparableModelContext`: the provider is the base before the first `.` of the part
/// before the first `/`; a string with no `/` is a bare model id.
fn parse_comparable(model: &str) -> (Option<&str>, &str) {
    match model.split_once('/') {
        None => (None, model),
        Some((provider, id)) => {
            let base = provider.split('.').next().unwrap_or("");
            (Some(base).filter(|b| !b.is_empty()), id)
        }
    }
}
