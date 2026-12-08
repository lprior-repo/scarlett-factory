//! The model wires over factory-turn's Rig transport: one blocking POST per model request.

use std::collections::BTreeMap;

use factory_turn::FactoryError;
use factory_turn::provider::WireRequest;
use factory_turn::rig_http::RigProvider;
use factory_turn::turn_wire::{ANTHROPIC_VERSION, TOOLS_BETA};
use serde_json::Value;

use crate::provider::{Provider, ProviderResponse};
use crate::request::Wire;

/// Posts each model request to `<base_url><wire path>` with the key headers of its wire.
pub struct RigTransport {
    base_url: String,
    api_key: String,
    http: RigProvider,
}

impl RigTransport {
    pub fn new(
        base_url: impl Into<String>,
        api_key: impl Into<String>,
    ) -> Result<Self, FactoryError> {
        let base_url = base_url.into();
        Ok(Self {
            http: RigProvider::new(base_url.clone())?,
            base_url,
            api_key: api_key.into(),
        })
    }

    /// The headers a wire's provider expects. Every harness turn carries tools, so the tools
    /// beta is always sent on Messages.
    fn headers(&self, wire: Wire) -> BTreeMap<String, String> {
        let mut headers =
            BTreeMap::from([("content-type".to_owned(), "application/json".to_owned())]);
        match wire {
            Wire::Responses => {
                headers.insert(
                    "authorization".to_owned(),
                    format!("Bearer {}", self.api_key),
                );
            }
            Wire::Anthropic => {
                headers.insert("x-api-key".to_owned(), self.api_key.clone());
                headers.insert("anthropic-version".to_owned(), ANTHROPIC_VERSION.to_owned());
                headers.insert("anthropic-beta".to_owned(), TOOLS_BETA.to_owned());
            }
        }
        headers
    }
}

impl Provider for RigTransport {
    fn post(&self, wire: Wire, body: &Value) -> ProviderResponse {
        let request = WireRequest {
            path: wire.path().to_owned(),
            headers: self.headers(wire),
            body: body.clone(),
        };
        match self.http.send_raw_blocking(&request) {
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
                    url: format!("{}{}", self.base_url, wire.path()),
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
