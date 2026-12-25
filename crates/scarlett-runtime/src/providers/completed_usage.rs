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
    pub provider_reported_cost: Option<i64>,
    pub billable: BillableTokens,
    pub usage: Usage,
}

/// Provider-reported token counts split into separately priced, disjoint
/// classes. A counter the provider did not report stays `None`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BillableTokens {
    /// Input neither read from nor written to a cache. If the provider counts
    /// cached input inside its input and did not say how much was read from a
    /// cache, this includes that share and `cached_share_unknown` is set.
    pub uncached_input: Option<u64>,
    pub cached_input_read: Option<u64>,
    pub cache_write: Option<u64>,
    pub output: Option<u64>,
    pub cached_share_unknown: bool,
    /// The reported total is not input plus output, so some billed tokens,
    /// such as reasoning, may be missing from both.
    pub inconsistent_total: bool,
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
    provider: Option<Arc<str>>,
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
        Self::begin_configured(observer, interrupted_observer, None)
    }

    pub(super) fn begin_configured(
        observer: Option<CompletionObserver>,
        interrupted_observer: Option<InterruptedCompletionObserver>,
        configured_provider: Option<&str>,
    ) -> Self {
        let provider = configured_provider
            .and_then(bounded_attribution)
            .map(Arc::from);
        Self {
            observer,
            interrupted_observer,
            provider,
            started_at: SystemTime::now(),
        }
    }
    pub(super) fn complete(
        self,
        response: &CompletionResponse,
        ended_at: SystemTime,
        redact: Option<&ErrorRedactor>,
    ) -> CompletedUsage {
        let completed = CompletedUsage {
            provider: self
                .observer
                .as_ref()
                .and_then(|observer| observer.provider.clone())
                .or_else(|| self.provider.clone()),
            model: reported_model(response, redact),
            started_at: self.started_at,
            ended_at,
            provider_reported_cost: reported_cost(response),
            billable: billable_tokens(response),
            usage: reported_usage(response),
        };
        if let Some(observer) = self.observer {
            (observer.observe)(completed.clone());
        }
        completed
    }

    pub(super) fn observes_interruption(&self) -> bool {
        self.interrupted_observer.is_some()
    }

    pub(super) fn interrupt(
        self,
        response: &CompletionResponse,
        interrupted_at: SystemTime,
        redact: Option<&ErrorRedactor>,
    ) -> PartialUsage {
        let partial = PartialUsage {
            provider: self
                .interrupted_observer
                .as_ref()
                .and_then(|observer| observer.provider.clone())
                .or_else(|| self.provider.clone()),
            model: reported_model(response, redact),
            started_at: self.started_at,
            interrupted_at,
            usage: interrupted_usage(response),
        };
        if let Some(observer) = self.interrupted_observer {
            (observer.observe)(partial.clone());
        }
        partial
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn completed_usage_keeps_only_exact_provider_cost_provenance() {
        for (usage, expected) in [
            (serde_json::json!({"prompt_tokens":10,"cost":0.2}), None),
            (
                serde_json::json!({"cost":0.2,"buyer_cost_micro":412}),
                Some(412),
            ),
            (serde_json::json!({"buyer_cost_micro":0}), Some(0)),
            (serde_json::json!({"buyer_cost_micro":-1}), None),
            (serde_json::json!({"buyer_cost_micro":1.5}), None),
            (serde_json::json!({"buyer_cost_micro":null}), None),
        ] {
            let observer = CompletionObserver::new("openai", |_| {});
            let invocation = ObservedInvocation::begin(Some(observer), None);
            let response = CompletionResponse::new(
                Vec::new(),
                Usage::new(),
                rig_core::completion::message::Origin::new("openai.chat", "openai", "model"),
                serde_json::json!({"usage":usage}),
            );
            let completed = invocation.complete(&response, SystemTime::now(), None);
            assert_eq!(completed.provider.as_deref(), Some("openai"));
            assert_eq!(completed.provider_reported_cost, expected);
            assert_eq!(completed.usage.cost, None);
        }
    }

    #[test]
    fn anthropic_raw_input_count_survives_missing_normalized_input() {
        let mut usage = Usage::new();
        usage.output_tokens = Some(3);
        usage.cached_input_tokens = Some(5);
        usage.cache_creation_input_tokens = Some(7);
        let response = CompletionResponse::new(
            Vec::new(),
            usage,
            rig_core::completion::message::Origin::new("anthropic.messages", "anthropic", "model"),
            serde_json::json!({"usage":{"input_tokens":11,"output_tokens":3}}),
        );
        assert_eq!(reported_usage(&response).input_tokens, Some(11));
        assert_eq!(billable_tokens(&response).uncached_input, None);
    }

    fn billable(api: &'static str, usage: Usage, raw: Value) -> BillableTokens {
        let origin = rig_core::completion::message::Origin::new(api, "provider", "model");
        billable_tokens(&CompletionResponse::new(Vec::new(), usage, origin, raw))
    }

    #[test]
    fn billable_tokens_never_count_cached_input_twice() {
        let mut usage = Usage::new();
        usage.input_tokens = Some(23);
        usage.output_tokens = Some(3);
        usage.cached_input_tokens = Some(5);
        usage.cache_creation_input_tokens = Some(7);
        let split = BillableTokens {
            uncached_input: Some(11),
            cached_input_read: Some(5),
            cache_write: Some(7),
            output: Some(3),
            ..BillableTokens::default()
        };
        // Anthropic reports 11 uncached tokens beside the 12 cached ones.
        let raw = serde_json::json!({"usage":{"input_tokens":11,"output_tokens":3}});
        assert_eq!(billable("anthropic.messages", usage, raw), split);
        // OpenAI reports 23 input tokens with the 12 cached ones inside.
        let raw = serde_json::json!({"usage":{"input_tokens":23,"output_tokens":3}});
        assert_eq!(billable("openai.responses", usage, raw), split);
        let raw = serde_json::json!({"usage":{"prompt_tokens":23,"completion_tokens":3,
            "prompt_tokens_details":{"cached_tokens":5,"cache_write_tokens":7}}});
        assert_eq!(billable("openai.chat", usage, raw), split);
        assert_eq!(
            billable("other.api", usage, Value::Null),
            BillableTokens::default()
        );
    }

    #[test]
    fn unreported_or_inconsistent_billable_counters_stay_unknown() {
        let mut usage = Usage::new();
        usage.input_tokens = Some(10);
        usage.output_tokens = Some(2);
        usage.cached_input_tokens = Some(0);
        for details in [
            serde_json::json!({}),
            serde_json::json!({"cached_tokens":null}),
        ] {
            let raw = serde_json::json!({"usage":{"prompt_tokens":10,"total_tokens":12,
                "prompt_tokens_details":details}});
            let tokens = billable("openai.chat", usage, raw);
            assert_eq!(tokens.cached_input_read, None);
            assert_eq!(tokens.uncached_input, Some(10));
            assert!(tokens.cached_share_unknown);
            assert_eq!(
                tokens.output, None,
                "an output derived from the total is not reported"
            );
        }
        // Reasoning counted outside the output: 10 + 2 is not 812.
        usage.total_tokens = Some(812);
        let raw = serde_json::json!({"usage":{"prompt_tokens":10,"completion_tokens":2,
            "total_tokens":812,"completion_tokens_details":{"reasoning_tokens":800}}});
        assert!(billable("openai.chat", usage, raw.clone()).inconsistent_total);
        assert!(billable("openai.responses", usage, raw.clone()).inconsistent_total);
        usage.total_tokens = Some(12);
        assert!(!billable("openai.chat", usage, raw).inconsistent_total);
        usage.cached_input_tokens = Some(11);
        assert_eq!(
            billable("openai.responses", usage, Value::Null).uncached_input,
            None
        );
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
        .or_else(|| {
            response
                .raw
                .get("model")
                .and_then(Value::as_str)
                .and_then(accepted_model)
        })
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

/// OpenAI counts cached tokens inside its input count and Anthropic counts them
/// beside it. The decoder's `input_tokens` includes them for both, so the
/// uncached share is what remains after the reported cache counts.
/// [`reported_input`] is not used: its fallback for a missing Anthropic count
/// can be an uncached count or a cache-only sum.
fn billable_tokens(response: &CompletionResponse) -> BillableTokens {
    let usage = &response.usage;
    let cached_input_read = match response.origin.api.as_str() {
        // The decoder fills an absent Chat cache count with zero.
        "openai.chat" => chat_usage(&response.raw).and_then(|usage| {
            [
                "/prompt_tokens_details/cached_tokens",
                "/num_cached_tokens",
                "/prompt_cache_hit_tokens",
            ]
            .iter()
            .find_map(|counter| usage.pointer(counter)?.as_u64())
        }),
        "openai.responses" | "anthropic.messages" => usage.cached_input_tokens,
        _ => return BillableTokens::default(),
    };
    let cache_write = usage.cache_creation_input_tokens;
    let output = reported_output(response);
    let counted = usage
        .input_tokens
        .zip(output)
        .map(|(input, output)| input.checked_add(output));
    BillableTokens {
        uncached_input: usage.input_tokens.and_then(|input| {
            input
                .checked_sub(cached_input_read.unwrap_or(0))?
                .checked_sub(cache_write.unwrap_or(0))
        }),
        cached_input_read,
        cache_write,
        output,
        cached_share_unknown: cached_input_read.is_none()
            && response.origin.api.as_str() != "anthropic.messages",
        inconsistent_total: usage.total_tokens.is_some() && counted != Some(usage.total_tokens),
    }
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
    let reported = response.raw.pointer("/usage/input_tokens")?.as_u64()?;
    if reported != 0 {
        return Some(reported);
    }
    response
        .usage
        .cached_input_tokens
        .unwrap_or(0)
        .checked_add(response.usage.cache_creation_input_tokens.unwrap_or(0))
}

fn chat_usage(raw: &Value) -> Option<&Value> {
    let top_usage = raw.get("usage").filter(|usage| !usage.is_null());
    top_usage.or_else(|| {
        let first = raw.pointer("/choices/0")?;
        if first.get("index").and_then(Value::as_u64).unwrap_or(0) == 0 {
            first.get("usage")
        } else {
            None
        }
    })
}

fn reported_cost(response: &CompletionResponse) -> Option<i64> {
    if response.origin.api.as_str() != "openai.chat" {
        return None;
    }
    let charge = chat_usage(&response.raw)?.get("buyer_cost_micro")?;
    i64::try_from(charge.as_u64()?).ok()
}

fn reported_output(response: &CompletionResponse) -> Option<u64> {
    if response.origin.api.as_str() != "openai.chat" {
        return response.usage.output_tokens;
    }
    let count = chat_usage(&response.raw)?
        .get("completion_tokens")?
        .as_u64()?;
    response
        .usage
        .output_tokens
        .filter(|output| *output == count)
}

fn bounded_attribution(value: &str) -> Option<&str> {
    (!value.is_empty() && value.len() <= MAX_ATTRIBUTION_BYTES).then_some(value)
}
