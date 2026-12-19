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
        let mut usage = response.usage;
        usage.input_tokens = reported_input(response);
        usage.output_tokens = reported_output(response);
        if usage.total_tokens.is_none() {
            usage.total_tokens = usage
                .input_tokens
                .zip(usage.output_tokens)
                .and_then(|(input, output)| input.checked_add(output));
        }
        (self.observer.observe)(CompletedUsage {
            provider: self.observer.provider,
            model,
            started_at: self.started_at,
            ended_at,
            usage,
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
