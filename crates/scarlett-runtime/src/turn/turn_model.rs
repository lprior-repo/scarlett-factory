use crate::turn::FactoryError;
use crate::turn::rig_http::RigProvider;
use crate::turn::turn_wire::ModelConfig;

const MAX_TOKENS: u64 = 128_000;

pub fn build_turn_model(
    model_id: impl Into<String>,
    base_url: impl Into<String>,
    api_key: impl Into<String>,
) -> Result<(RigProvider, ModelConfig), FactoryError> {
    let provider = RigProvider::new(base_url)?;
    let config = ModelConfig {
        model: model_id.into(),
        max_tokens: MAX_TOKENS,
        instructions: None,
        api_key: Some(api_key.into()),
    };
    Ok((provider, config))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_model_id_still_builds_a_usable_config() {
        let (provider, config) = build_turn_model("", "http://127.0.0.1:9", "key").unwrap();
        let _ = provider;
        assert_eq!(config.model, "");
        assert_eq!(config.api_key.as_deref(), Some("key"));
    }

    #[test]
    fn missing_api_key_is_explicit_at_turn_time() {
        let (_, config) = build_turn_model("m", "http://127.0.0.1:9", "").unwrap();
        assert_eq!(config.api_key.as_deref(), Some(""));
    }
}
