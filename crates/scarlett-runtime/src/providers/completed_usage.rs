use std::sync::Arc;
use std::time::SystemTime;

use rig_core::completion::{CompletionResponse, Usage};
use serde_json::Value;

use super::ErrorRedactor;

const MAX_ATTRIBUTION_BYTES: usize = 512;

#[derive(Clone, Debug, PartialEq)]
pub struct CompletedUsage {
    pub provider: Option<Arc<str>>,
    pub model: Option<String>,
    pub started_at: SystemTime,
    pub ended_at: SystemTime,
    pub usage: Usage,
}

/// Provider-reported usage observed before a stream ended. Missing counters
/// stay `None`; these lower bounds are separate from completed usage.
#[derive(Clone, Debug, PartialEq)]
pub struct PartialUsage {
    pub provider: Option<Arc<str>>,
    pub model: Option<String>,
    pub started_at: SystemTime,
    pub interrupted_at: SystemTime,
    pub usage: Usage,
}

#[derive(Clone)]
pub(super) struct CompletionObserver {
    provider: Option<Arc<str>>,
    observe: Arc<dyn Fn(CompletedUsage) + Send + Sync>,
}

#[derive(Clone)]
pub(super) struct InterruptedCompletionObserver {
    provider: Option<Arc<str>>,
    observe: Arc<dyn Fn(PartialUsage) + Send + Sync>,
}

pub(super) struct ObservedInvocation {
    observer: Option<CompletionObserver>,
    interrupted_observer: Option<InterruptedCompletionObserver>,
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
}

impl InterruptedCompletionObserver {
    pub(super) fn new(
        provider: &str,
        observe: impl Fn(PartialUsage) + Send + Sync + 'static,
    ) -> Self {
        Self {
            provider: bounded_attribution(provider).map(Arc::from),
            observe: Arc::new(observe),
        }
    }
}

impl ObservedInvocation {
    pub(super) fn begin(
        observer: Option<CompletionObserver>,
        interrupted_observer: Option<InterruptedCompletionObserver>,
    ) -> Self {
        Self {
            observer,
            interrupted_observer,
            started_at: SystemTime::now(),
        }
    }
    pub(super) fn complete(
        self,
        response: &CompletionResponse,
        ended_at: SystemTime,
        redact: Option<&ErrorRedactor>,
    ) {
        let Some(observer) = self.observer else {
            return;
        };
        let model = reported_model(response, redact);
        let usage = reported_usage(response);
        (observer.observe)(CompletedUsage {
            provider: observer.provider,
            model,
            started_at: self.started_at,
            ended_at,
            usage,
        });
    }

    pub(super) fn observes_interruption(&self) -> bool {
        self.interrupted_observer.is_some()
    }

    pub(super) fn interrupt(
        self,
        response: &CompletionResponse,
        interrupted_at: SystemTime,
        redact: Option<&ErrorRedactor>,
    ) {
        let Some(observer) = self.interrupted_observer else {
            return;
        };
        (observer.observe)(PartialUsage {
            provider: observer.provider,
            model: reported_model(response, redact),
            started_at: self.started_at,
            interrupted_at,
            usage: interrupted_usage(response),
        });
    }
}

fn reported_model(response: &CompletionResponse, redact: Option<&ErrorRedactor>) -> Option<String> {
    let accepted_model = |model: &str| {
        bounded_attribution(model)
            .filter(|model| redact.is_none_or(|redact| redact(model) == *model))
            .map(str::to_owned)
    };
    response
        .model()
        .and_then(accepted_model)
        .or_else(|| accepted_model(&response.origin.model))
}

fn reported_usage(response: &CompletionResponse) -> Usage {
    let mut usage = response.usage;
    usage.input_tokens = reported_input(response);
    usage.output_tokens = reported_output(response);
    if usage.total_tokens.is_none() {
        usage.total_tokens = usage
            .input_tokens
            .zip(usage.output_tokens)
            .and_then(|(input, output)| input.checked_add(output));
    }
    usage
}

fn interrupted_usage(response: &CompletionResponse) -> Usage {
    if response.origin.api.as_str() != "anthropic.messages" {
        return reported_usage(response);
    }
    let Some(raw) = response.raw.get("usage").filter(|usage| usage.is_object()) else {
        return reported_usage(response);
    };
    let mut usage = response.usage;
    usage.cached_input_tokens = usage
        .cached_input_tokens
        .or_else(|| raw.get("cache_read_input_tokens").and_then(Value::as_u64));
    usage.cache_creation_input_tokens = usage.cache_creation_input_tokens.or_else(|| {
        raw.get("cache_creation_input_tokens")
            .and_then(Value::as_u64)
    });
    if usage.input_tokens.is_none()
        && let Some(uncached) = raw.get("input_tokens").and_then(Value::as_u64)
    {
        usage.input_tokens = uncached
            .checked_add(usage.cached_input_tokens.unwrap_or(0))
            .and_then(|input| input.checked_add(usage.cache_creation_input_tokens.unwrap_or(0)));
    }
    usage.output_tokens = usage
        .output_tokens
        .or_else(|| raw.get("output_tokens").and_then(Value::as_u64));
    usage.reasoning_tokens = usage.reasoning_tokens.or_else(|| {
        raw.pointer("/output_tokens_details/thinking_tokens")
            .and_then(Value::as_u64)
    });
    if usage.total_tokens.is_none() {
        usage.total_tokens = usage
            .input_tokens
            .zip(usage.output_tokens)
            .and_then(|(input, output)| input.checked_add(output));
    }
    usage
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
