//! The HTTP adapter behind `ChatProvider`: one POST per request to
//! `{base_url}/chat/completions`, with the original's bearer auth and JSON body.
//! A 2xx answer is read lazily as server-sent events, one parsed chunk per
//! `data:` line, ending at `data: [DONE]`. A non-2xx answer is returned whole as
//! `ChatReply::Status`, as the controller expects. Only transport failures are
//! errors.
//!
//! Retries follow the original's `retryWithExponentialBackoffRespectingRetryHeaders`
//! (`@mastra/core`): a 408, 409, 429 or 5xx answer is posted again with the same
//! body, at most twice, after a delay that starts at 2000 ms and doubles, unless
//! the `retry-after-ms` or `retry-after` header gives a shorter wait. HTTP-date
//! `retry-after` values are not parsed, so they fall back to the backoff delay.

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read};
use std::thread;

use serde_json::Value;

use crate::FactoryError;
use crate::controller_chat::{ChatProvider, ChatReply};
use crate::retry::RetryPolicy;

/// Posts chat-completions requests to an OpenAI-compatible endpoint.
pub struct HttpChatProvider {
    agent: ureq::Agent,
    url: String,
    api_key: String,
}

impl HttpChatProvider {
    pub fn new(base_url: &str, api_key: &str) -> Self {
        let config = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .build();
        Self {
            agent: ureq::Agent::new_with_config(config),
            url: format!("{}/chat/completions", base_url.trim_end_matches('/')),
            api_key: api_key.to_owned(),
        }
    }

    fn post(&self, payload: &str) -> Result<ChatReply, FactoryError> {
        let response = self
            .agent
            .post(&self.url)
            .header("authorization", format!("Bearer {}", self.api_key))
            .header("content-type", "application/json")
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
        let mut reader = BufReader::new(response.into_body().into_reader());
        if (200..300).contains(&status) {
            return Ok(ChatReply::Stream(Box::new(SseChunks {
                lines: reader,
                done: false,
            })));
        }
        let mut text = String::new();
        reader
            .read_to_string(&mut text)
            .map_err(|e| FactoryError::new(format!("transport: {e}")))?;
        Ok(ChatReply::Status {
            status,
            url: self.url.clone(),
            headers,
            body: text,
        })
    }
}

impl ChatProvider for HttpChatProvider {
    fn stream(&self, body: &Value) -> Result<ChatReply, FactoryError> {
        let payload = serde_json::to_string(body)
            .map_err(|e| FactoryError::new(format!("request body: {e}")))?;
        let mut policy = RetryPolicy::new();
        loop {
            let reply = self.post(&payload)?;
            if let ChatReply::Status {
                status, headers, ..
            } = &reply
                && let Some(wait) = policy.wait_after(*status, headers)
            {
                thread::sleep(wait);
                continue;
            }
            return Ok(reply);
        }
    }
}

/// Parses server-sent events lazily. An event is the `data:` lines before a
/// blank line, joined with `\n` as the SSE spec requires; it is parsed once.
struct SseChunks<R: BufRead> {
    lines: R,
    done: bool,
}

impl<R: BufRead> Iterator for SseChunks<R> {
    type Item = Result<Value, FactoryError>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.done {
            return None;
        }
        let mut data: Option<String> = None;
        let mut line = String::new();
        loop {
            line.clear();
            match self.lines.read_line(&mut line) {
                Err(e) => {
                    self.done = true;
                    return Some(Err(FactoryError::new(format!("transport: {e}"))));
                }
                Ok(0) => {
                    // An event cut off before its blank line is discarded, per the SSE spec.
                    self.done = true;
                    return None;
                }
                Ok(_) => {}
            }
            let text = line.trim_end_matches(['\r', '\n']);
            if text.is_empty() {
                let Some(event) = data.take() else {
                    continue;
                };
                if event == "[DONE]" {
                    self.done = true;
                    return None;
                }
                return Some(event_value(&event));
            }
            if let Some(value) = text.strip_prefix("data:") {
                let value = value.strip_prefix(' ').unwrap_or(value);
                match data.as_mut() {
                    Some(joined) => {
                        joined.push('\n');
                        joined.push_str(value);
                    }
                    None => data = Some(value.to_owned()),
                }
            }
        }
    }
}

/// The parsed JSON of one event's data. Data that is not JSON is an error.
fn event_value(data: &str) -> Result<Value, FactoryError> {
    serde_json::from_str(data).map_err(|e| FactoryError::new(format!("stream chunk: {e}")))
}
