//! The model wires over factory-turn's Rig transport: one blocking POST per model request.
//! The model is `factory_turn::turn_model::build_turn_model`; this module only maps a wire's
//! path and key headers onto it.

use std::collections::BTreeMap;

use factory_turn::FactoryError;
use factory_turn::provider::WireRequest;
use factory_turn::rig_http::RigProvider;
use factory_turn::turn_model::build_turn_model;
use factory_turn::turn_wire::{ANTHROPIC_VERSION, ModelConfig, TOOLS_BETA};
use serde_json::Value;

use crate::provider::{Provider, ProviderResponse};
use crate::request::Wire;

/// The headers a wire's provider expects for `api_key`. Every harness turn carries tools, so the
/// tools beta is always sent on Messages.
fn headers(wire: Wire, api_key: &str) -> BTreeMap<String, String> {
    let mut headers = BTreeMap::from([("content-type".to_owned(), "application/json".to_owned())]);
    match wire {
        Wire::Responses => {
            headers.insert("authorization".to_owned(), format!("Bearer {api_key}"));
        }
        Wire::Anthropic => {
            headers.insert("x-api-key".to_owned(), api_key.to_owned());
            headers.insert("anthropic-version".to_owned(), ANTHROPIC_VERSION.to_owned());
            headers.insert("anthropic-beta".to_owned(), TOOLS_BETA.to_owned());
        }
    }
    headers
}

impl Provider for (RigProvider, ModelConfig) {
    fn post(&self, wire: Wire, body: &Value) -> ProviderResponse {
        let (http, config) = self;
        let Some(api_key) = config.api_key.as_deref() else {
            return ProviderResponse::Transport {
                message: "model config has no api key".to_owned(),
            };
        };
        let request = WireRequest {
            path: wire.path().to_owned(),
            headers: headers(wire, api_key),
            body: body.clone(),
        };
        match http.send_raw_blocking(&request) {
            Ok(reply) => {
                let body = String::from_utf8_lossy(&reply.body).into_owned();
                if (200..300).contains(&reply.status) {
                    return ProviderResponse::Ok { body };
                }
                let headers = reply
                    .headers
                    .iter()
                    .filter_map(|(name, value)| {
                        Some((name.as_str().to_owned(), value.to_str().ok()?.to_owned()))
                    })
                    .collect();
                ProviderResponse::Http {
                    url: format!("{}{}", http.base_url(), wire.path()),
                    status: reply.status,
                    headers,
                    body,
                }
            }
            Err(error) => ProviderResponse::Transport {
                message: error.to_string(),
            },
        }
    }
}

/// The synchronous model for the sync [`Provider`] harness: `build_turn_model` with its transport
/// wrapped in an owned runtime. Build and drop it outside async code.
pub fn sync_turn_model(
    model_id: impl Into<String>,
    base_url: impl Into<String>,
    api_key: impl Into<String>,
) -> Result<(RigProvider, ModelConfig), FactoryError> {
    let (http, config) = build_turn_model(model_id, base_url, api_key)?;
    Ok((RigProvider::from_http(http)?, config))
}
