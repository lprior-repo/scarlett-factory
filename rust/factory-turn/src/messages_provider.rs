//! The Anthropic Messages adapter: posts one `WireRequest` to its path on the
//! configured origin and returns the HTTP status with the parsed JSON body. A
//! 408, 409, 429 or 5xx answer is posted again under the shared retry rule
//! (`retry`); other statuses are final. A body that is not JSON comes back as a
//! string. Transport failures are returned as errors, not retried.

use std::collections::BTreeMap;
use std::io::Read;
use std::thread;

use serde_json::Value;

use crate::FactoryError;
use crate::provider::{Provider, ProviderReply, WireRequest};
use crate::retry::{RetryPolicy, now_epoch_ms};

/// Posts Messages requests to `origin` (scheme, host and optional port).
pub struct HttpMessagesProvider {
    agent: ureq::Agent,
    origin: String,
}

/// One HTTP answer, before the retry decision.
struct Attempt {
    status: u16,
    headers: BTreeMap<String, String>,
    body: Value,
    raw: String,
}

impl HttpMessagesProvider {
    pub fn new(origin: &str) -> Self {
        let config = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .build();
        Self {
            agent: ureq::Agent::new_with_config(config),
            origin: origin.trim_end_matches('/').to_owned(),
        }
    }

    fn post(&self, request: &WireRequest, payload: &str) -> Result<Attempt, FactoryError> {
        let mut builder = self.agent.post(format!("{}{}", self.origin, request.path));
        for (name, value) in &request.headers {
            builder = builder.header(name.as_str(), value.as_str());
        }
        let mut response = builder
            .send(payload)
            .map_err(|e| FactoryError::new(format!("transport: {e}")))?;
        let status = response.status().as_u16();
        let headers = response
            .headers()
            .iter()
            .filter_map(|(name, value)| {
                Some((name.as_str().to_owned(), value.to_str().ok()?.to_owned()))
            })
            .collect::<BTreeMap<_, _>>();
        let mut text = String::new();
        response
            .body_mut()
            .as_reader()
            .read_to_string(&mut text)
            .map_err(|e| FactoryError::new(format!("transport: {e}")))?;
        let body = serde_json::from_str(&text).unwrap_or_else(|_| Value::String(text.clone()));
        Ok(Attempt {
            status,
            headers,
            body,
            raw: text,
        })
    }
}

impl Provider for HttpMessagesProvider {
    fn send(&self, request: &WireRequest) -> Result<ProviderReply, FactoryError> {
        let payload = serde_json::to_string(&request.body)
            .map_err(|e| FactoryError::new(format!("request body: {e}")))?;
        let mut policy = RetryPolicy::new();
        loop {
            let attempt = self.post(request, &payload)?;
            if let Some(wait) = policy.wait_after(attempt.status, &attempt.headers, now_epoch_ms())
            {
                thread::sleep(wait);
                continue;
            }
            return Ok(ProviderReply {
                status: attempt.status,
                body: attempt.body,
                raw: attempt.raw,
            });
        }
    }
}
