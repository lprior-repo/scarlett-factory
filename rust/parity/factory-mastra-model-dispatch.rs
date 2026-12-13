use axum::http::StatusCode;
use factory_turn::complete_structured::{self, StructuredError};
pub(super) use factory_turn::rig_boundary::anthropic_max_output_tokens;
use serde_json::Value;

type DispatchError = (StatusCode, String);

fn http_error(error: StructuredError) -> DispatchError {
    let status = if error.is_gateway() {
        StatusCode::BAD_GATEWAY
    } else {
        StatusCode::INTERNAL_SERVER_ERROR
    };
    (status, error.to_string())
}

pub(super) async fn structured_output_text(
    model: &str,
    system: &str,
    user: &str,
    schema: &Value,
) -> Result<Option<String>, DispatchError> {
    complete_structured::structured_output_text(model, system, user, schema)
        .await
        .map_err(http_error)
}

pub(super) fn missing_models_dev_api_key(provider: &str, model: &str) -> Option<DispatchError> {
    complete_structured::missing_models_dev_api_key(provider, model).map(http_error)
}

pub(super) fn unknown_provider_error(provider: &str, model: &str) -> Option<DispatchError> {
    complete_structured::unknown_provider_error(provider, model).map(http_error)
}
