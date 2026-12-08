//! Structured-output dispatch for the agent and dataset handlers. The provider requests live in
//! `factory_turn::complete_structured`; this module maps their errors onto HTTP responses.

use axum::http::StatusCode;
use factory_turn::complete_structured::{self, StructuredError};
use serde_json::Value;

type DispatchError = (StatusCode, String);

fn dispatch_error(error: StructuredError) -> DispatchError {
    let status = if error.is_gateway() {
        StatusCode::BAD_GATEWAY
    } else {
        StatusCode::INTERNAL_SERVER_ERROR
    };
    (status, error.to_string())
}

/// Sends one json_schema-constrained request and returns the text the model produced, if any.
pub(super) async fn structured_output_text(
    model: &str,
    system: &str,
    user: &str,
    schema: &Value,
) -> Result<Option<String>, DispatchError> {
    complete_structured::structured_output_text(model, system, user, schema)
        .await
        .map_err(dispatch_error)
}

/// The `getApiKey` failure for a models.dev provider whose key env vars are all unset.
pub(super) fn missing_models_dev_api_key(provider: &str, model: &str) -> Option<DispatchError> {
    complete_structured::missing_models_dev_api_key(provider, model).map(dispatch_error)
}

/// Mastra's `Could not find config` failure for a provider absent from the models.dev registry.
pub(super) fn unknown_provider_error(provider: &str, model: &str) -> Option<DispatchError> {
    complete_structured::unknown_provider_error(provider, model).map(dispatch_error)
}
