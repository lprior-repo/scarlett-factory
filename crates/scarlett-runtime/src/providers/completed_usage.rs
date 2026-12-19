use std::num::NonZeroU64;
use std::sync::Arc;
use std::time::SystemTime;

use rig_core::completion::CompletionResponse;
use serde_json::Value;

use super::ErrorRedactor;

const MAX_ATTRIBUTION_BYTES: usize = 512;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum UsagePrice {
    CompleteUsd(f64),
    PartialUsd(f64),
    InvalidUsd,
}

#[derive(Clone, Debug, PartialEq)]
pub struct CompletedUsage {
    pub provider: Option<Arc<str>>,
    pub model: Option<String>,
    pub started_at: SystemTime,
    pub ended_at: SystemTime,
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub cache_read_tokens: Option<NonZeroU64>,
    pub reasoning_tokens: Option<NonZeroU64>,
    pub price: Option<UsagePrice>,
}

#[derive(Clone)]
pub(super) struct CompletionObserver {
    provider: Option<Arc<str>>,
    observe: Arc<dyn Fn(CompletedUsage) + Send + Sync>,
}

pub(super) struct ObservedInvocation {
    observer: CompletionObserver,
    started_at: SystemTime,
}

impl CompletionObserver {
    pub(super) fn new(
        provider: &str,
        observe: impl Fn(CompletedUsage) + Send + Sync + 'static,
    ) -> Self {
        Self {
            provider: bounded_attribution(provider).map(Arc::from),
            observe: Arc::new(observe),
        }
    }

    pub(super) fn begin(&self) -> ObservedInvocation {
        ObservedInvocation {
            observer: self.clone(),
            started_at: SystemTime::now(),
        }
    }
}

impl ObservedInvocation {
    pub(super) fn complete(
        self,
        response: &CompletionResponse,
        ended_at: SystemTime,
        redact: Option<&ErrorRedactor>,
    ) {
        let accepted_model = |model: &str| {
            bounded_attribution(model)
                .filter(|model| redact.is_none_or(|redact| redact(model) == *model))
                .map(str::to_owned)
        };
        let model = response
            .model()
            .and_then(accepted_model)
            .or_else(|| accepted_model(&response.origin.model));
        let usage = &response.usage;
        let price = usage.cost.map(|cost| {
            if !cost.total.is_finite() || cost.total < 0.0 {
                UsagePrice::InvalidUsd
            } else if cost.is_complete() {
                UsagePrice::CompleteUsd(cost.total)
            } else {
                UsagePrice::PartialUsd(cost.total)
            }
        });
        (self.observer.observe)(CompletedUsage {
            provider: self.observer.provider,
            model,
            started_at: self.started_at,
            ended_at,
            input_tokens: reported_input(response),
            output_tokens: reported_output(response),
            cache_read_tokens: usage.cached_input_tokens.and_then(NonZeroU64::new),
            reasoning_tokens: usage.reasoning_tokens.and_then(NonZeroU64::new),
            price,
        });
    }
}

fn reported_input(response: &CompletionResponse) -> Option<u64> {
    let normalized = response.usage.input_tokens;
    if response.origin.api.as_str() != "anthropic.messages" || normalized.is_some() {
        return normalized;
    }
    if response.raw.pointer("/usage/input_tokens")?.as_u64() != Some(0) {
        return None;
    }
    response
        .usage
        .cached_input_tokens
        .unwrap_or(0)
        .checked_add(response.usage.cache_creation_input_tokens.unwrap_or(0))
}

fn reported_output(response: &CompletionResponse) -> Option<u64> {
    if response.origin.api.as_str() != "openai.chat" {
        return response.usage.output_tokens;
    }
    let raw = &response.raw;
    let top_usage = raw.get("usage").filter(|usage| !usage.is_null());
    let reported = top_usage.or_else(|| {
        let first = raw.pointer("/choices/0")?;
        if first.get("index").and_then(Value::as_u64).unwrap_or(0) == 0 {
            first.get("usage")
        } else {
            None
        }
    })?;
    let count = reported.get("completion_tokens")?.as_u64()?;
    response
        .usage
        .output_tokens
        .filter(|output| *output == count)
}

fn bounded_attribution(value: &str) -> Option<&str> {
    (!value.is_empty() && value.len() <= MAX_ATTRIBUTION_BYTES).then_some(value)
}
