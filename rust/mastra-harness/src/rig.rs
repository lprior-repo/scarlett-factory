//! The Responses wire over factory-turn's Rig transport: one blocking POST per model request.

use std::collections::BTreeMap;

use factory_turn::FactoryError;
use factory_turn::provider::WireRequest;
use factory_turn::rig_http::RigProvider;
use serde_json::Value;

use crate::provider::{Provider, ProviderResponse};
use crate::run::RESPONSES_PATH;

/// Posts each model request to `<base_url>/v1/responses` with a bearer key.
pub struct RigResponses {
    base_url: String,
    api_key: String,
    http: RigProvider,
}

impl RigResponses {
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
}

impl Provider for RigResponses {
    fn post_responses(&self, body: &Value) -> ProviderResponse {
        let request = WireRequest {
            path: RESPONSES_PATH.to_owned(),
            headers: BTreeMap::from([
                (
                    "authorization".to_owned(),
                    format!("Bearer {}", self.api_key),
                ),
                ("content-type".to_owned(), "application/json".to_owned()),
            ]),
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
                    url: format!("{}{RESPONSES_PATH}", self.base_url),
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
