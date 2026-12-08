//! The model a harness turn calls: the Rig client for its base URL and the config for its model id.
//! The wire (path and headers) is chosen per request by the caller, not here.

use crate::FactoryError;
use crate::rig_http::RigProvider;
use crate::turn_wire::ModelConfig;

/// Output cap of the Anthropic Messages request.
const MAX_TOKENS: u64 = 128_000;

/// Builds the Rig client for `base_url` and the config for `model_id`.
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
