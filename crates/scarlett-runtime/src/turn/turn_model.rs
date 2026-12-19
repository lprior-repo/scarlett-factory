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
