//! Resolved observational-memory config, parsed from the runtime dump of the original
//! (`tests/fixtures/scarlett-factory-om-config.json`, made by
//! `tests/fixtures/dump-scarlett-om-config.mjs`). It holds the fields the native port consumes.
//! Parse rules: `parseActivationTTLConfig` (`@mastra/memory` `dist/src-CHDmfrJu.js:38019-38045`)
//! and the Memory threadConfig block (`dist/src-CHDmfrJu.js:41576-41640`).

use std::collections::HashSet;
use std::fmt;

use mastra_memory::js;
use mastra_memory::om::thresholds::{BufferTokens, Threshold};
use serde_json::Value;

use crate::reflect::activation::{ActivateAfterIdle, ActivationTtl};
use crate::reflect::config::ReflectionOptions;

/// A dump field that is absent or has the wrong shape.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfigError {
    Missing(&'static str),
    Invalid(&'static str),
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Missing(field) => write!(f, "missing OM config field `{field}`"),
            Self::Invalid(field) => write!(f, "invalid OM config field `{field}`"),
        }
    }
}

impl std::error::Error for ConfigError {}

/// The observation block (`observation` in the dump).
#[derive(Debug, Clone, PartialEq)]
pub struct ObservationConfig {
    /// `bufferTokens`: `None` when unset, `Disabled` for `false`.
    pub buffer_tokens: Option<BufferTokens>,
    pub buffer_activation: f64,
    pub message_tokens: Threshold,
    pub block_after: f64,
    pub previous_observer_tokens: f64,
    pub thread_title: bool,
    pub observe_attachments: String,
    pub instruction: String,
}

/// The resolved `observationalMemory` option as Scarlett's Factory runs it.
#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedOmConfig {
    pub enabled: bool,
    pub scope: String,
    pub temporal_markers: bool,
    /// `retrieval.vector`.
    pub vector_retrieval: bool,
    pub activate_after_idle: ActivateAfterIdle,
    pub activate_on_provider_change: bool,
    pub observation: ObservationConfig,
    pub reflection: ReflectionOptions,
}

impl ResolvedOmConfig {
    /// Parses the `observationalMemory` block of one dump entry.
    pub fn from_dump(block: &Value) -> Result<Self, ConfigError> {
        let observation = get(block, "observation")?;
        let reflection = get(block, "reflection")?;
        Ok(Self {
            enabled: bool_of(block, "enabled")?,
            scope: str_of(block, "scope")?,
            temporal_markers: bool_of(block, "temporalMarkers")?,
            vector_retrieval: bool_of(get(block, "retrieval")?, "vector")?,
            activate_after_idle: parse_activate_after_idle(get(block, "activateAfterIdle")?)?,
            activate_on_provider_change: bool_of(block, "activateOnProviderChange")?,
            observation: ObservationConfig {
                buffer_tokens: buffer_tokens(observation)?,
                buffer_activation: f64_of(observation, "bufferActivation")?,
                message_tokens: threshold(observation, "messageTokens")?,
                block_after: f64_of(observation, "blockAfter")?,
                previous_observer_tokens: f64_of(observation, "previousObserverTokens")?,
                thread_title: bool_of(observation, "threadTitle")?,
                observe_attachments: str_of(observation, "observeAttachments")?,
                instruction: str_of(observation, "instruction")?,
            },
            reflection: ReflectionOptions {
                observation_tokens: threshold(reflection, "observationTokens")?,
                buffer_activation: f64_of(reflection, "bufferActivation")?,
                block_after: f64_of(reflection, "blockAfter")?,
            },
        })
    }
}

fn get<'a>(value: &'a Value, key: &'static str) -> Result<&'a Value, ConfigError> {
    value.get(key).ok_or(ConfigError::Missing(key))
}

fn f64_of(value: &Value, key: &'static str) -> Result<f64, ConfigError> {
    get(value, key)?.as_f64().ok_or(ConfigError::Invalid(key))
}

fn bool_of(value: &Value, key: &'static str) -> Result<bool, ConfigError> {
    get(value, key)?.as_bool().ok_or(ConfigError::Invalid(key))
}

fn str_of(value: &Value, key: &'static str) -> Result<String, ConfigError> {
    get(value, key)?
        .as_str()
        .map(str::to_owned)
        .ok_or(ConfigError::Invalid(key))
}

/// A fixed number, or `{ min, max }`.
fn threshold(value: &Value, key: &'static str) -> Result<Threshold, ConfigError> {
    let field = get(value, key)?;
    if let Some(fixed) = field.as_f64() {
        return Ok(Threshold::Fixed(fixed));
    }
    if field.is_object() {
        return Ok(Threshold::Range {
            min: f64_of(field, "min")?,
            max: f64_of(field, "max")?,
        });
    }
    Err(ConfigError::Invalid(key))
}

/// `bufferTokens`: absent is `None`, `false` disables, a number is a ratio or an absolute count.
fn buffer_tokens(observation: &Value) -> Result<Option<BufferTokens>, ConfigError> {
    match observation.get("bufferTokens") {
        None => Ok(None),
        Some(Value::Bool(false)) => Ok(Some(BufferTokens::Disabled)),
        Some(value) => value
            .as_f64()
            .map(|tokens| Some(BufferTokens::Tokens(tokens)))
            .ok_or(ConfigError::Invalid("bufferTokens")),
    }
}

/// `parseActivationTTL`: `false`, `"auto"`, a non-negative number of milliseconds, or a duration
/// string. Numbers keep their fraction (`0.5` is half a millisecond), as in the dist.
fn parse_ttl(value: &Value, field: &'static str) -> Result<ActivationTtl, ConfigError> {
    match value {
        Value::Bool(false) => Ok(ActivationTtl::Disabled),
        Value::Number(number) => {
            let ms = number.as_f64().ok_or(ConfigError::Invalid(field))?;
            if ms.is_finite() && ms >= 0.0 {
                Ok(ActivationTtl::Millis(ms))
            } else {
                Err(ConfigError::Invalid(field))
            }
        }
        Value::String(text) if text == "auto" => Ok(ActivationTtl::Auto),
        Value::String(text) => parse_duration(js::trim(text), field).map(ActivationTtl::Millis),
        _ => Err(ConfigError::Invalid(field)),
    }
}

/// The dist's `^(\d+(?:\.\d+)?)\s*(unit)$` (case-insensitive), applied to an already trimmed
/// string. A product that overflows to `Infinity` is kept, as the dist does; a non-finite amount
/// is rejected.
fn parse_duration(text: &str, field: &'static str) -> Result<f64, ConfigError> {
    let bytes = text.as_bytes();
    let int_end = bytes.iter().take_while(|b| b.is_ascii_digit()).count();
    if int_end == 0 {
        return Err(ConfigError::Invalid(field));
    }
    let mut amount_end = int_end;
    if bytes.get(int_end) == Some(&b'.') {
        let frac_len = bytes[int_end + 1..]
            .iter()
            .take_while(|b| b.is_ascii_digit())
            .count();
        if frac_len > 0 {
            amount_end = int_end + 1 + frac_len;
        }
    }
    let amount: f64 = text[..amount_end]
        .parse()
        .map_err(|_| ConfigError::Invalid(field))?;
    if !amount.is_finite() {
        return Err(ConfigError::Invalid(field));
    }
    let unit = text[amount_end..]
        .trim_start_matches(js::is_js_space)
        .to_ascii_lowercase();
    let multiplier = match unit.as_str() {
        "ms" | "msec" | "msecs" | "millisecond" | "milliseconds" => 1.0,
        "s" | "sec" | "secs" | "second" | "seconds" => 1e3,
        "m" | "min" | "mins" | "minute" | "minutes" => 6e4,
        "h" | "hr" | "hrs" | "hour" | "hours" => 36e5,
        _ => return Err(ConfigError::Invalid(field)),
    };
    Ok(amount * multiplier)
}

/// `parseActivationTTLConfig`: a scalar TTL, or a map keyed by provider with an optional
/// `default`. A `default: false` is dropped, so a map without a usable default has no TTL for
/// unlisted providers.
fn parse_activate_after_idle(value: &Value) -> Result<ActivateAfterIdle, ConfigError> {
    const FIELD: &str = "activateAfterIdle";
    let Some(map) = value.as_object() else {
        return parse_ttl(value, FIELD).map(ActivateAfterIdle::Scalar);
    };
    if map.is_empty() {
        return Err(ConfigError::Invalid(FIELD));
    }
    let mut default = None;
    let mut providers: Vec<(String, ActivationTtl)> = Vec::new();
    let mut seen = HashSet::new();
    for (raw_key, entry) in map {
        let key = raw_key.trim().to_lowercase();
        if key.is_empty() || key.contains('.') || key.contains('/') || !seen.insert(key.clone()) {
            return Err(ConfigError::Invalid(FIELD));
        }
        let ttl = parse_ttl(entry, FIELD)?;
        if key == "default" {
            default = match ttl {
                ActivationTtl::Disabled => None,
                ttl => Some(ttl),
            };
        } else {
            providers.push((key, ttl));
        }
    }
    Ok(ActivateAfterIdle::Map { default, providers })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::reflect::activation::{ActivationTtl, ModelContext, resolve_activation_ttl};
    use crate::reflect::config::{FACTORY_REFLECTION, resolve_reflect_config};

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    const DUMP: &str = include_str!("../tests/fixtures/scarlett-factory-om-config.json");

    fn dumped_block() -> Result<Value, Box<dyn std::error::Error>> {
        let dump: Value = serde_json::from_str(DUMP)?;
        dump.get(0)
            .and_then(|entry| entry.get("observationalMemory"))
            .cloned()
            .ok_or_else(|| "dump has no observationalMemory block".into())
    }

    #[test]
    fn native_parse_of_the_dump_matches_scarlett_factory_config() -> TestResult {
        let config = ResolvedOmConfig::from_dump(&dumped_block()?)?;
        assert!(config.enabled);
        assert_eq!(config.scope, "thread");
        assert!(config.temporal_markers);
        assert!(config.vector_retrieval);
        assert!(config.activate_on_provider_change);
        assert_eq!(
            config.observation.buffer_tokens,
            Some(BufferTokens::Tokens(0.2))
        );
        assert_eq!(config.observation.buffer_activation, 2000.0);
        assert_eq!(
            config.observation.message_tokens,
            Threshold::Fixed(30_000.0)
        );
        assert_eq!(config.observation.block_after, 2.0);
        assert_eq!(config.observation.previous_observer_tokens, 1000.0);
        assert!(config.observation.thread_title);
        assert_eq!(config.observation.observe_attachments, "auto");
        assert!(
            config
                .observation
                .instruction
                .starts_with("Messages wrapped in")
        );
        assert_eq!(config.reflection, FACTORY_REFLECTION);
        Ok(())
    }

    #[test]
    fn dumped_activate_after_idle_resolves_anthropic_to_one_hour() -> TestResult {
        let config = ResolvedOmConfig::from_dump(&dumped_block()?)?;
        let anthropic = ModelContext {
            provider: Some("anthropic"),
            model_id: Some("claude"),
            openai_prompt_cache_retention: None,
        };
        assert_eq!(
            resolve_activation_ttl(&config.activate_after_idle, anthropic),
            Some(3_600_000.0)
        );
        let google = ModelContext {
            provider: Some("google"),
            ..anthropic
        };
        assert_eq!(
            resolve_activation_ttl(&config.activate_after_idle, google),
            Some(86_400_000.0)
        );
        Ok(())
    }

    #[test]
    fn dumped_reflection_block_resolves_to_the_dumped_thresholds() -> TestResult {
        let config = ResolvedOmConfig::from_dump(&dumped_block()?)?;
        let resolved = resolve_reflect_config(config.reflection);
        assert_eq!(resolved.observation_threshold, 40_000.0);
        assert_eq!(resolved.activation_ratio, 0.5);
        assert_eq!(resolved.retention_floor, 20_000.0);
        assert_eq!(resolved.block_after_tokens, Some(44_000.0));
        Ok(())
    }

    const ACTIVATION_TTL_CASES: &str = include_str!("../tests/fixtures/activation-ttl-cases.json");

    /// The fixture's encoding of one dist TTL: `"undefined"` (absent or `false`), `"auto"`,
    /// `"false"` (a provider disabled explicitly), or `{"ms": "<JS number text>"}`.
    fn expected_ttl(encoded: &Value) -> Result<ActivationTtl, Box<dyn std::error::Error>> {
        match encoded {
            Value::String(text) if text == "undefined" || text == "false" => {
                Ok(ActivationTtl::Disabled)
            }
            Value::String(text) if text == "auto" => Ok(ActivationTtl::Auto),
            Value::Object(object) => {
                let ms = object
                    .get("ms")
                    .and_then(Value::as_str)
                    .ok_or("ttl object without ms")?;
                Ok(ActivationTtl::Millis(ms.parse::<f64>()?))
            }
            other => Err(format!("unexpected ttl encoding {other}").into()),
        }
    }

    #[test]
    fn activate_after_idle_matches_the_recorded_dist_parser() -> TestResult {
        let cases: Vec<Value> = serde_json::from_str(ACTIVATION_TTL_CASES)?;
        assert!(cases.len() > 80, "fixture shrank to {} cases", cases.len());
        for case in &cases {
            let input = case.get("input").ok_or("case without input")?;
            let output = case.get("output").ok_or("case without output")?;
            let kind = output
                .get("kind")
                .and_then(Value::as_str)
                .ok_or("no kind")?;
            let parsed = parse_activate_after_idle(input);
            match kind {
                "error" => assert!(parsed.is_err(), "expected error for {input}"),
                "scalar" => {
                    let expected = expected_ttl(output.get("ttl").ok_or("no ttl")?)?;
                    assert_eq!(
                        parsed?,
                        ActivateAfterIdle::Scalar(expected),
                        "scalar for {input}"
                    );
                }
                "map" => {
                    let default = match output.get("default").ok_or("no default")? {
                        Value::String(text) if text == "absent" => None,
                        encoded => Some(expected_ttl(encoded)?),
                    };
                    let mut providers = Vec::new();
                    for pair in output
                        .get("providers")
                        .and_then(Value::as_array)
                        .ok_or("no providers")?
                    {
                        let key = pair.get(0).and_then(Value::as_str).ok_or("no key")?;
                        let encoded = pair.get(1).ok_or("no provider ttl")?;
                        providers.push((key.to_string(), expected_ttl(encoded)?));
                    }
                    providers.sort_by(|a, b| a.0.cmp(&b.0));
                    let ActivateAfterIdle::Map {
                        default: got_default,
                        providers: mut got_providers,
                    } = parsed?
                    else {
                        return Err(format!("expected a map for {input}").into());
                    };
                    got_providers.sort_by(|a, b| a.0.cmp(&b.0));
                    assert_eq!(got_default, default, "default for {input}");
                    assert_eq!(got_providers, providers, "providers for {input}");
                }
                other => return Err(format!("unknown kind {other}").into()),
            }
        }
        Ok(())
    }

    #[test]
    fn fractional_millisecond_ttl_is_kept_not_truncated() -> TestResult {
        assert_eq!(
            parse_ttl(&serde_json::json!(0.5), "f")?,
            ActivationTtl::Millis(0.5)
        );
        assert_eq!(
            parse_ttl(&serde_json::json!("0.5ms"), "f")?,
            ActivationTtl::Millis(0.5)
        );
        assert_eq!(
            parse_ttl(&serde_json::json!("1.5h"), "f")?,
            ActivationTtl::Millis(5_400_000.0)
        );
        Ok(())
    }

    #[test]
    fn map_rejects_empty_and_case_insensitive_duplicate_keys() -> TestResult {
        assert!(parse_activate_after_idle(&serde_json::json!({})).is_err());
        assert!(
            parse_activate_after_idle(&serde_json::json!({"default": "auto", "Default": "1h"}))
                .is_err()
        );
        assert!(
            parse_activate_after_idle(&serde_json::json!({"anthropic.messages": "1h"})).is_err()
        );
        Ok(())
    }

    #[test]
    fn map_without_default_has_no_ttl_for_unlisted_providers() -> TestResult {
        let parsed = parse_activate_after_idle(&serde_json::json!({
            "default": false,
            "anthropic": "1h"
        }))?;
        let google = ModelContext {
            provider: Some("google"),
            model_id: None,
            openai_prompt_cache_retention: None,
        };
        assert_eq!(resolve_activation_ttl(&parsed, google), None);
        Ok(())
    }
}
