use std::collections::BTreeMap;
use std::thread;

use serde_json::Value;

use crate::FactoryError;
use crate::http_transport::{HttpTransport, ResponseBody, TransportError};
use crate::provider::{Provider, ProviderReply, WireRequest};
use crate::retry::{RetryPolicy, now_epoch_ms};

pub struct HttpMessagesProvider {
    transport: HttpTransport,
    origin: String,
}

struct Attempt {
    status: u16,
    headers: BTreeMap<String, String>,
    body: Value,
    raw: String,
}

impl HttpMessagesProvider {
    pub fn new(origin: &str) -> Self {
        Self {
            transport: HttpTransport::new(),
            origin: origin.trim_end_matches('/').to_owned(),
        }
    }

    fn post(&self, request: &WireRequest, payload: &str) -> Result<Attempt, FactoryError> {
        let url = format!("{}{}", self.origin, request.path);
        let response = self
            .transport
            .post(&url, &request.headers, payload, None)
            .map_err(TransportError::into_factory_error)?;
        let status = response.status;
        let headers = response.headers;
        let text = match response.body {
            ResponseBody::Text(text) => text,
            ResponseBody::Stream(stream) => {
                drop(stream);
                return Err(FactoryError::new("transport: expected buffered response"));
            }
        };
        let body = match serde_json::from_str(&text) {
            Ok(body) => body,
            Err(_) => Value::String(text.clone()),
        };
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
            .map_err(|error| FactoryError::new(format!("request body: {error}")))?;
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
