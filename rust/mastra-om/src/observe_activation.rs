//! Observe-side buffer activation: the trigger decision in `ObservationalMemory.activate`
//! (`@mastra/memory` `dist/src-CHDmfrJu.js:40130-40183`) and the message helpers it reads
//! (`getLastActivityFromMessages` 37961, `getLastModelFromMessages` 37982, `formatModelContext`
//! 37978, `didProviderChange` 33461, `parseComparableModelContext` 33453).

use mastra_memory::om::message::OmMessage;
use serde_json::Value;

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

/// `activate`'s trigger block. Returns the trigger to activate with, or `None` to skip.
/// Precedence: provider change, then TTL, then the pending-token threshold.
pub fn decide(
    input: &ActivationInput<'_>,
    threshold_status: impl FnOnce() -> (f64, f64),
) -> Option<Trigger> {
    if !input.has_buffered_chunks {
        return None;
    }
    if !input.check_threshold {
        return Some(Trigger::Threshold);
    }
    let config = input.config;
    let ttl = resolve_activation_ttl(&config.activate_after_idle, input.actor);
    let ttl_expired = match (ttl, last_activity_ms(input.messages)) {
        (Some(ttl), Some(last)) => i128::from(input.now_ms) - i128::from(last) >= i128::from(ttl),
        _ => false,
    };
    let actor_model = format_model_context(input.actor.provider, input.actor.model_id);
    let last_model = last_model(input.messages);
    if config.activate_on_provider_change
        && did_provider_change(actor_model.as_deref(), last_model.as_deref())
    {
        return Some(Trigger::ProviderChange);
    }
    if ttl_expired {
        return Some(Trigger::Ttl);
    }
    let (pending, threshold) = threshold_status();
    (pending >= threshold).then_some(Trigger::Threshold)
}

/// `getLastActivityFromMessages`: the newest assistant message decides. Its last non-`data-*`
/// part's `createdAt` wins; otherwise the message's own `createdAt`, where 0 is falsy and absent.
pub fn last_activity_ms(messages: &[OmMessage]) -> Option<i64> {
    let message = messages.iter().rev().find(|m| m.role == "assistant")?;
    let parts = message.content.get("parts").and_then(Value::as_array);
    if let Some(parts) = parts {
        for part in parts.iter().rev() {
            if part.is_null() {
                continue;
            }
            let is_data = part
                .get("type")
                .and_then(Value::as_str)
                .is_some_and(|t| t.starts_with("data-"));
            if is_data {
                continue;
            }
            if let Some(created) = part.get("createdAt").and_then(Value::as_i64) {
                return Some(created);
            }
        }
    }
    message.created_at_ms.filter(|ms| *ms != 0)
}

/// `getLastModelFromMessages`: the newest assistant message's last non-empty `step-start` model,
/// else its metadata `provider/modelId`.
pub fn last_model(messages: &[OmMessage]) -> Option<String> {
    for message in messages.iter().rev() {
        if message.role != "assistant" {
            continue;
        }
        let parts = message.content.get("parts").and_then(Value::as_array);
        for part in parts.into_iter().flatten().rev() {
            if part.get("type").and_then(Value::as_str) == Some("step-start")
                && let Some(model) = part.get("model").and_then(Value::as_str)
                && !model.is_empty()
            {
                return Some(model.to_owned());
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
            return Some(model);
        }
    }
    None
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
