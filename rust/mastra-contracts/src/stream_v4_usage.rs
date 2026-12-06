//! AI SDK v4 usage projection into the pinned Mastra usage model.

use crate::observability_usage::UsageStats;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LanguageModelUsageV4 {
    pub prompt_tokens: f64,
    pub completion_tokens: f64,
    pub total_tokens: Option<f64>,
}

/// The provider total is intentionally omitted; exporters derive their own.
pub fn convert_v4_usage(usage: Option<LanguageModelUsageV4>) -> UsageStats {
    usage.map_or_else(UsageStats::default, |usage| UsageStats {
        input_tokens: Some(usage.prompt_tokens),
        output_tokens: Some(usage.completion_tokens),
        ..UsageStats::default()
    })
}

#[cfg(test)]
mod tests {
    use super::{LanguageModelUsageV4, convert_v4_usage};
    use crate::observability_usage::{UsageStats, braintrust_usage_metrics};

    #[test]
    fn absent_usage_has_no_counts_but_explicit_zero_is_reported() {
        assert_eq!(convert_v4_usage(None), UsageStats::default());
        let usage = convert_v4_usage(Some(LanguageModelUsageV4 {
            prompt_tokens: 0.0,
            completion_tokens: 0.0,
            total_tokens: None,
        }));
        assert_eq!(usage.input_tokens, Some(0.0));
        assert_eq!(usage.output_tokens, Some(0.0));
    }

    #[test]
    fn inconsistent_provider_total_does_not_override_the_projected_counts() {
        let usage = convert_v4_usage(Some(LanguageModelUsageV4 {
            prompt_tokens: 7.0,
            completion_tokens: 11.0,
            total_tokens: Some(99.0),
        }));
        let metrics = braintrust_usage_metrics(Some(&usage));
        assert_eq!(metrics.get("prompt_tokens"), Some(&7.0));
        assert_eq!(metrics.get("completion_tokens"), Some(&11.0));
        assert_eq!(metrics.get("tokens"), Some(&18.0));
    }
}
