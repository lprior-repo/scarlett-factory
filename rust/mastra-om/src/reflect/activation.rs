//! Reflection activation: the TTL and provider-change trigger decision. Port of
//! `activation-ttl.ts` (`@mastra/memory` `dist/src-CHDmfrJu.js:32904-32960`) and the trigger
//! selection in `maybeReflect` (`dist/src-CHDmfrJu.js:37362-37369`).

use super::Trigger;

const MINUTE_MS: u64 = 60_000;
const HOUR_MS: u64 = 60 * MINUTE_MS;
const SHORT_TTL_MS: u64 = 5 * MINUTE_MS;
const OPENAI_EXTENDED_TTL_MS: u64 = HOUR_MS;
const GEMINI_TTL_MS: u64 = 24 * HOUR_MS;
const DEEPSEEK_TTL_MS: u64 = HOUR_MS;
const GROQ_TTL_MS: u64 = 2 * HOUR_MS;

/// The model context `resolveAutoActivationTTL` reads.
#[derive(Clone, Copy, Debug, Default)]
pub struct ModelContext<'a> {
    pub provider: Option<&'a str>,
    pub model_id: Option<&'a str>,
    /// `providerOptions.openai.promptCacheRetention`, lowercased by the caller or here.
    pub openai_prompt_cache_retention: Option<&'a str>,
}

/// One `activateAfterIdle` value: a scalar TTL (or `auto`, or disabled), or a per-provider map.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActivationTtl {
    /// `false`: TTL activation is off.
    Disabled,
    /// `"auto"`: resolved per provider.
    Auto,
    /// A fixed TTL in milliseconds.
    Millis(u64),
}

/// `activateAfterIdle`: scalar form. The per-provider map form is `ProviderMap` below.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActivateAfterIdle<'a> {
    Scalar(ActivationTtl),
    Map {
        default: ActivationTtl,
        providers: &'a [(&'a str, ActivationTtl)],
    },
}

/// `normalize`: lowercase, empty when absent.
fn normalize(value: Option<&str>) -> String {
    value.unwrap_or("").to_lowercase()
}

/// `isOpenAIShortTtlModel`.
fn is_openai_short_ttl_model(model_id: &str) -> bool {
    if model_id.starts_with("gpt-4") {
        return true;
    }
    let Some(rest) = model_id.strip_prefix("gpt-5") else {
        return false;
    };
    if rest.is_empty() || rest.starts_with('-') {
        return true;
    }
    // `\.([1-4])(?:$|-)`
    match rest.strip_prefix('.') {
        Some(digits) => {
            let mut chars = digits.chars();
            matches!(chars.next(), Some('1'..='4')) && matches!(chars.next(), None | Some('-'))
        }
        None => false,
    }
}

/// `resolveAutoActivationTTL`. Returns the TTL in milliseconds.
fn resolve_auto_activation_ttl(context: ModelContext<'_>) -> u64 {
    let provider = normalize(context.provider);
    let model_id = normalize(context.model_id);
    if provider.contains("openai") {
        let retention = context
            .openai_prompt_cache_retention
            .map(str::to_lowercase)
            .unwrap_or_default();
        return match retention.as_str() {
            "24h" => OPENAI_EXTENDED_TTL_MS,
            "in_memory" => SHORT_TTL_MS,
            _ if is_openai_short_ttl_model(&model_id) => SHORT_TTL_MS,
            _ => OPENAI_EXTENDED_TTL_MS,
        };
    }
    if provider.contains("google") || provider.contains("gemini") {
        return GEMINI_TTL_MS;
    }
    if provider.contains("deepseek") {
        return DEEPSEEK_TTL_MS;
    }
    if provider.contains("groq") {
        return GROQ_TTL_MS;
    }
    SHORT_TTL_MS
}

/// `resolveActivationTTL`: the TTL in milliseconds, or `None` when activation-by-idle is off.
pub fn resolve_activation_ttl(
    activate_after_idle: ActivateAfterIdle<'_>,
    context: ModelContext<'_>,
) -> Option<u64> {
    let ttl = match activate_after_idle {
        ActivateAfterIdle::Scalar(ttl) => ttl,
        ActivateAfterIdle::Map { default, providers } => {
            let key = normalize(context.provider);
            let key = key.split('.').next().unwrap_or("");
            providers
                .iter()
                .find(|(name, _)| !key.is_empty() && *name == key)
                .map_or(default, |(_, ttl)| *ttl)
        }
    };
    match ttl {
        ActivationTtl::Disabled => None,
        ActivationTtl::Auto => Some(resolve_auto_activation_ttl(context)),
        ActivationTtl::Millis(ms) => Some(ms),
    }
}

/// The trigger `maybeReflect` picks once it decides to reflect: threshold first, then provider
/// change, then TTL. `None` when none applies and the cycle should return early.
pub fn select_trigger(
    observation_tokens: f64,
    reflect_threshold: f64,
    ttl_expired: bool,
    provider_changed: bool,
) -> Option<Trigger> {
    if observation_tokens >= reflect_threshold {
        Some(Trigger::Threshold)
    } else if provider_changed {
        Some(Trigger::ProviderChange)
    } else if ttl_expired {
        Some(Trigger::Ttl)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx<'a>(provider: &'a str, model_id: &'a str) -> ModelContext<'a> {
        ModelContext {
            provider: Some(provider),
            model_id: Some(model_id),
            openai_prompt_cache_retention: None,
        }
    }

    #[test]
    fn anthropic_auto_is_five_minutes() {
        assert_eq!(
            resolve_activation_ttl(
                ActivateAfterIdle::Scalar(ActivationTtl::Auto),
                ctx("anthropic", "claude")
            ),
            Some(SHORT_TTL_MS)
        );
    }

    #[test]
    fn scarlett_map_resolves_anthropic_to_one_hour_and_default_auto() {
        let providers = [("anthropic", ActivationTtl::Millis(HOUR_MS))];
        let map = ActivateAfterIdle::Map {
            default: ActivationTtl::Auto,
            providers: &providers,
        };
        assert_eq!(
            resolve_activation_ttl(map, ctx("anthropic", "claude")),
            Some(HOUR_MS)
        );
        assert_eq!(
            resolve_activation_ttl(map, ctx("google", "gemini-3.5-flash")),
            Some(GEMINI_TTL_MS)
        );
    }

    #[test]
    fn openai_short_models_and_retention_override() {
        let auto = ActivateAfterIdle::Scalar(ActivationTtl::Auto);
        assert_eq!(
            resolve_activation_ttl(auto, ctx("openai", "gpt-4o")),
            Some(SHORT_TTL_MS)
        );
        assert_eq!(
            resolve_activation_ttl(auto, ctx("openai", "gpt-5")),
            Some(SHORT_TTL_MS)
        );
        assert_eq!(
            resolve_activation_ttl(auto, ctx("openai", "gpt-5.2-mini")),
            Some(SHORT_TTL_MS)
        );
        assert_eq!(
            resolve_activation_ttl(auto, ctx("openai", "gpt-5.5")),
            Some(OPENAI_EXTENDED_TTL_MS)
        );
        let extended = ModelContext {
            openai_prompt_cache_retention: Some("24H"),
            ..ctx("openai", "gpt-4o")
        };
        assert_eq!(
            resolve_activation_ttl(auto, extended),
            Some(OPENAI_EXTENDED_TTL_MS)
        );
    }

    #[test]
    fn disabled_yields_none() {
        assert_eq!(
            resolve_activation_ttl(
                ActivateAfterIdle::Scalar(ActivationTtl::Disabled),
                ctx("anthropic", "c")
            ),
            None
        );
    }

    #[test]
    fn trigger_priority_is_threshold_then_provider_then_ttl() {
        assert_eq!(
            select_trigger(40_000.0, 40_000.0, true, true),
            Some(Trigger::Threshold)
        );
        assert_eq!(
            select_trigger(10.0, 40_000.0, true, true),
            Some(Trigger::ProviderChange)
        );
        assert_eq!(
            select_trigger(10.0, 40_000.0, true, false),
            Some(Trigger::Ttl)
        );
        assert_eq!(select_trigger(10.0, 40_000.0, false, false), None);
    }
}
