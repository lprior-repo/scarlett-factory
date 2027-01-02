use crate::agents::model_catalog::model_openai_prompt_cache_retention;

use super::Trigger;

const MINUTE_MS: f64 = 60_000.0;
const HOUR_MS: f64 = 60.0 * MINUTE_MS;
const SHORT_TTL_MS: f64 = 5.0 * MINUTE_MS;
const OPENAI_EXTENDED_TTL_MS: f64 = HOUR_MS;
const GEMINI_TTL_MS: f64 = 24.0 * HOUR_MS;
const DEEPSEEK_TTL_MS: f64 = HOUR_MS;
const GROQ_TTL_MS: f64 = 2.0 * HOUR_MS;

#[derive(Clone, Copy, Debug, Default)]
pub struct ModelContext<'a> {
    pub provider: Option<&'a str>,
    pub model_id: Option<&'a str>,
    pub openai_prompt_cache_retention: Option<&'a str>,
}

impl<'a> ModelContext<'a> {
    /// Populate `openai_prompt_cache_retention` from the `rig-core` built-in
    /// catalog when it was not explicitly supplied by the caller.
    pub fn with_catalog_cache_retention(mut self) -> Self {
        if self.openai_prompt_cache_retention.is_none() {
            self.openai_prompt_cache_retention = resolve_model_context_retention(self);
        }
        self
    }
}

/// Resolve the effective OpenAI prompt cache retention (`"24h"` or `"in_memory"`)
/// for `context`, preserving any explicit caller value and otherwise consulting
/// the `rig-core` built-in catalog.
pub fn resolve_model_context_retention<'a>(context: ModelContext<'a>) -> Option<&'a str> {
    if let Some(explicit) = context
        .openai_prompt_cache_retention
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        return Some(explicit);
    }
    let model_id = context.model_id?.trim();
    if model_id.is_empty() {
        return None;
    }
    if model_id.contains('/') {
        return model_openai_prompt_cache_retention(model_id);
    }
    match context.provider.map(str::trim).filter(|p| !p.is_empty()) {
        Some(provider) => {
            let qualified = format!("{provider}/{model_id}");
            model_openai_prompt_cache_retention(&qualified).or_else(|| {
                let base = provider.split('.').next()?;
                (base != provider)
                    .then(|| model_openai_prompt_cache_retention(&format!("{base}/{model_id}")))
                    .flatten()
            })
        }
        None => model_openai_prompt_cache_retention(model_id),
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ActivationTtl {
    Disabled,
    Auto,
    Millis(f64),
}

#[derive(Clone, Debug, PartialEq)]
pub enum ActivateAfterIdle {
    Scalar(ActivationTtl),
    Map {
        default: Option<ActivationTtl>,
        providers: Vec<(String, ActivationTtl)>,
    },
}

fn normalize(value: Option<&str>) -> String {
    match value {
        Some(value) => value.to_lowercase(),
        None => String::new(),
    }
}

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
    match rest.strip_prefix('.') {
        Some(digits) => {
            let mut chars = digits.chars();
            matches!(chars.next(), Some('1'..='4')) && matches!(chars.next(), None | Some('-'))
        }
        None => false,
    }
}

fn resolve_auto_activation_ttl(context: ModelContext<'_>) -> f64 {
    let provider = normalize(context.provider);
    let model_id = normalize(context.model_id);
    if provider.contains("openai") {
        let retention = normalize(context.openai_prompt_cache_retention);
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

pub fn resolve_activation_ttl(
    activate_after_idle: &ActivateAfterIdle,
    context: ModelContext<'_>,
) -> Option<f64> {
    let ttl = match activate_after_idle {
        ActivateAfterIdle::Scalar(ttl) => *ttl,
        ActivateAfterIdle::Map { default, providers } => {
            let provider = normalize(context.provider);
            let key = match provider.split('.').next() {
                Some(key) => key,
                None => "",
            };
            match providers
                .iter()
                .find(|(name, _)| !key.is_empty() && name.as_str() == key)
            {
                Some((_, ttl)) => *ttl,
                None => (*default)?,
            }
        }
    };
    match ttl {
        ActivationTtl::Disabled => None,
        ActivationTtl::Auto => Some(resolve_auto_activation_ttl(context)),
        ActivationTtl::Millis(ms) => Some(ms),
    }
}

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
        let auto = ActivateAfterIdle::Scalar(ActivationTtl::Auto);
        assert_eq!(
            resolve_activation_ttl(&auto, ctx("anthropic", "claude")),
            Some(SHORT_TTL_MS)
        );
    }

    #[test]
    fn map_entry_wins_over_default_and_missing_default_is_none() {
        let map = ActivateAfterIdle::Map {
            default: Some(ActivationTtl::Auto),
            providers: vec![("anthropic".to_string(), ActivationTtl::Millis(HOUR_MS))],
        };
        assert_eq!(
            resolve_activation_ttl(&map, ctx("anthropic", "c")),
            Some(HOUR_MS)
        );
        assert_eq!(
            resolve_activation_ttl(&map, ctx("google", "gemini-3.5-flash")),
            Some(GEMINI_TTL_MS)
        );
        let no_default = ActivateAfterIdle::Map {
            default: None,
            providers: vec![],
        };
        assert_eq!(
            resolve_activation_ttl(&no_default, ctx("google", "g")),
            None
        );
    }

    #[test]
    fn openai_short_models_and_retention_override() {
        let auto = ActivateAfterIdle::Scalar(ActivationTtl::Auto);
        assert_eq!(
            resolve_activation_ttl(&auto, ctx("openai", "gpt-4o")),
            Some(SHORT_TTL_MS)
        );
        assert_eq!(
            resolve_activation_ttl(&auto, ctx("openai", "gpt-5")),
            Some(SHORT_TTL_MS)
        );
        assert_eq!(
            resolve_activation_ttl(&auto, ctx("openai", "gpt-5.2-mini")),
            Some(SHORT_TTL_MS)
        );
        assert_eq!(
            resolve_activation_ttl(&auto, ctx("openai", "gpt-5.5")),
            Some(OPENAI_EXTENDED_TTL_MS)
        );
        let extended = ModelContext {
            openai_prompt_cache_retention: Some("24H"),
            ..ctx("openai", "gpt-4o")
        };
        assert_eq!(
            resolve_activation_ttl(&auto, extended),
            Some(OPENAI_EXTENDED_TTL_MS)
        );
    }

    #[test]
    fn disabled_yields_none() {
        let off = ActivateAfterIdle::Scalar(ActivationTtl::Disabled);
        assert_eq!(resolve_activation_ttl(&off, ctx("anthropic", "c")), None);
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

    #[test]
    fn catalog_cache_retention_drives_auto_ttl_for_openai_models() {
        let auto = ActivateAfterIdle::Scalar(ActivationTtl::Auto);

        let gpt54 = ctx("openai", "gpt-5.4").with_catalog_cache_retention();
        assert_eq!(gpt54.openai_prompt_cache_retention, Some("24h"));
        assert_eq!(
            resolve_activation_ttl(&auto, gpt54),
            Some(OPENAI_EXTENDED_TTL_MS)
        );

        let gpt41 = ctx("openai", "gpt-4.1").with_catalog_cache_retention();
        assert_eq!(gpt41.openai_prompt_cache_retention, Some("24h"));
        assert_eq!(
            resolve_activation_ttl(&auto, gpt41),
            Some(OPENAI_EXTENDED_TTL_MS)
        );

        let gpt4o = ctx("openai", "gpt-4o").with_catalog_cache_retention();
        assert_eq!(gpt4o.openai_prompt_cache_retention, Some("in_memory"));
        assert_eq!(resolve_activation_ttl(&auto, gpt4o), Some(SHORT_TTL_MS));

        let wire_fast = ctx("openai.responses", "gpt-5.4:fast").with_catalog_cache_retention();
        assert_eq!(wire_fast.openai_prompt_cache_retention, Some("24h"));
        assert_eq!(
            resolve_activation_ttl(&auto, wire_fast),
            Some(OPENAI_EXTENDED_TTL_MS)
        );

        let unqualified = ModelContext {
            provider: None,
            model_id: Some("gpt-4.1"),
            openai_prompt_cache_retention: None,
        };
        assert_eq!(resolve_model_context_retention(unqualified), Some("24h"));
    }

    #[test]
    fn catalog_cache_retention_preserves_explicit_override_and_skips_non_openai() {
        let auto = ActivateAfterIdle::Scalar(ActivationTtl::Auto);

        let explicit_short = ModelContext {
            openai_prompt_cache_retention: Some("in_memory"),
            ..ctx("openai", "gpt-5.4")
        }
        .with_catalog_cache_retention();
        assert_eq!(
            explicit_short.openai_prompt_cache_retention,
            Some("in_memory")
        );
        assert_eq!(
            resolve_activation_ttl(&auto, explicit_short),
            Some(SHORT_TTL_MS)
        );

        let explicit_long = ModelContext {
            openai_prompt_cache_retention: Some("24H"),
            ..ctx("openai", "gpt-4o")
        }
        .with_catalog_cache_retention();
        assert_eq!(explicit_long.openai_prompt_cache_retention, Some("24H"));
        assert_eq!(
            resolve_activation_ttl(&auto, explicit_long),
            Some(OPENAI_EXTENDED_TTL_MS)
        );

        let claude = ctx("anthropic", "claude-sonnet-4-5").with_catalog_cache_retention();
        assert_eq!(claude.openai_prompt_cache_retention, None);

        let unknown = ctx("openai", "no-such-model").with_catalog_cache_retention();
        assert_eq!(unknown.openai_prompt_cache_retention, None);
    }
}
