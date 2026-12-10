//! `selectApiKeyEnvVar` (netlify-BT7R5zDf.js, models.dev gateway helpers).

use super::TransformError;
use super::js::js_length;
use serde_json::Value;

const PREFERRED_SUFFIXES: [&str; 5] = ["_API_TOKEN", "_API_KEY", "_TOKEN", "_KEY", "_PAT"];

/// `envVars?.length` falsy yields the fallback. `env.find` only exists on arrays, so any other truthy length throws in the original.
pub fn select_api_key_env_var(
    env_vars: Option<&Value>,
    provider_id: &str,
) -> Result<String, TransformError> {
    let fallback = format!("{}_API_KEY", provider_id.to_uppercase().replace('-', "_"));
    let Some(env_vars) = env_vars else {
        return Ok(fallback);
    };
    let length = js_length(env_vars).unwrap_or(0.0);
    if length.is_nan() || length == 0.0 {
        return Ok(fallback);
    }
    let Value::Array(items) = env_vars else {
        return Err(TransformError("models.dev env is not an array"));
    };
    for suffix in PREFERRED_SUFFIXES {
        for item in items {
            let Value::String(name) = item else {
                return Err(TransformError("models.dev env entry is not a string"));
            };
            if name.ends_with(suffix) {
                return Ok(name.clone());
            }
        }
    }
    match items.first() {
        Some(Value::String(first)) if !first.is_empty() => Ok(first.clone()),
        _ => Ok(fallback),
    }
}
