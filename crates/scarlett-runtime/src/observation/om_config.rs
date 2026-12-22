use std::collections::HashSet;
use std::fmt;

use crate::memory::js;
use crate::memory::om::thresholds::{BufferTokens, Threshold};
use serde_json::Value;

use crate::observation::reflect::activation::{ActivateAfterIdle, ActivationTtl};
use crate::observation::reflect::config::ReflectionOptions;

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

#[derive(Debug, Clone, PartialEq)]
pub struct ObservationConfig {
    pub buffer_tokens: Option<BufferTokens>,
    pub buffer_activation: f64,
    pub message_tokens: Threshold,
    pub block_after: f64,
    pub previous_observer_tokens: f64,
    pub thread_title: bool,
    pub observe_attachments: String,
    pub instruction: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedOmConfig {
    pub enabled: bool,
    pub scope: String,
    pub temporal_markers: bool,
    pub vector_retrieval: bool,
    pub activate_after_idle: ActivateAfterIdle,
    pub activate_on_provider_change: bool,
    pub observation: ObservationConfig,
    pub reflection: ReflectionOptions,
}

impl ResolvedOmConfig {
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
    use crate::observation::reflect::activation::{
        ActivationTtl, ModelContext, resolve_activation_ttl,
    };
    use crate::observation::reflect::config::{FACTORY_REFLECTION, resolve_reflect_config};

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    

    

    

    

    

    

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
