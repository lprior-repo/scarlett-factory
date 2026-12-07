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
use std::time::Duration;

use serde_json::Value;

use crate::FactoryError;
use crate::controller_chat::{ChatProvider, ChatReply};

const MAX_RETRIES: u32 = 2;
const INITIAL_DELAY_MS: f64 = 2000.0;
const BACKOFF_FACTOR: f64 = 2.0;
const MAX_HEADER_DELAY_MS: f64 = 60_000.0;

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
        let mut delay_ms = INITIAL_DELAY_MS;
        let mut retries = 0;
        loop {
            let reply = self.post(&payload)?;
            let wait_ms = match &reply {
                ChatReply::Status {
                    status, headers, ..
                } if is_retryable(*status) && retries < MAX_RETRIES => {
                    Some(retry_delay_ms(headers, delay_ms))
                }
                _ => None,
            };
            let Some(wait_ms) = wait_ms else {
                return Ok(reply);
            };
            thread::sleep(Duration::from_secs_f64(wait_ms / 1000.0));
            retries += 1;
            delay_ms *= BACKOFF_FACTOR;
        }
    }
}

/// The original's `APICallError` retry rule for a status answer.
fn is_retryable(status: u16) -> bool {
    matches!(status, 408 | 409 | 429) || status >= 500
}

/// The original's `getRetryDelayInMs`: a header delay wins when it is usable
/// and either under a minute or shorter than the backoff delay.
fn retry_delay_ms(headers: &BTreeMap<String, String>, backoff_ms: f64) -> f64 {
    let header_ms = headers
        .get("retry-after-ms")
        .and_then(|v| js_parse_float(v))
        .or_else(|| {
            headers
                .get("retry-after")
                .and_then(|v| js_parse_float(v))
                .map(|seconds| seconds * 1000.0)
        });
    match header_ms {
        Some(ms) if ms >= 0.0 && (ms < MAX_HEADER_DELAY_MS || ms < backoff_ms) => ms,
        _ => backoff_ms,
    }
}

/// `parseFloat`: the longest leading prefix of the text that is a number.
fn js_parse_float(text: &str) -> Option<f64> {
    let text = text.trim_start();
    (1..=text.len())
        .rev()
        .filter(|&end| text.is_char_boundary(end))
        .find_map(|end| text[..end].parse::<f64>().ok())
        .filter(|ms| !ms.is_nan())
}

/// Parses `data:` lines of a server-sent event stream, lazily.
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
        let mut line = String::new();
        loop {
            line.clear();
            match self.lines.read_line(&mut line) {
                Err(e) => {
                    self.done = true;
                    return Some(Err(FactoryError::new(format!("transport: {e}"))));
                }
                Ok(0) => {
                    self.done = true;
                    return None;
                }
                Ok(_) => {}
            }
            let Some(data) = line.trim_end().strip_prefix("data:") else {
                continue;
            };
            let data = data.trim_start();
            if data == "[DONE]" {
                self.done = true;
                return None;
            }
            return Some(
                serde_json::from_str(data)
                    .map_err(|e| FactoryError::new(format!("stream chunk: {e}"))),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::retry_delay_ms;

    fn headers(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect()
    }

    #[test]
    fn backoff_applies_without_usable_header() {
        assert_eq!(retry_delay_ms(&headers(&[]), 2000.0), 2000.0);
        assert_eq!(
            retry_delay_ms(&headers(&[("retry-after", "soon")]), 2000.0),
            2000.0
        );
    }

    #[test]
    fn retry_after_ms_beats_seconds_and_backoff() {
        let both = headers(&[("retry-after-ms", "250"), ("retry-after", "3")]);
        assert_eq!(retry_delay_ms(&both, 2000.0), 250.0);
    }

    #[test]
    fn retry_after_seconds_are_used_when_shorter_than_backoff_cap() {
        assert_eq!(
            retry_delay_ms(&headers(&[("retry-after", "3")]), 2000.0),
            3000.0
        );
        assert_eq!(
            retry_delay_ms(&headers(&[("retry-after", "0")]), 2000.0),
            0.0
        );
    }

    #[test]
    fn long_header_delay_needs_to_be_shorter_than_backoff() {
        assert_eq!(
            retry_delay_ms(&headers(&[("retry-after", "120")]), 180_000.0),
            120_000.0
        );
        assert_eq!(
            retry_delay_ms(&headers(&[("retry-after", "120")]), 4000.0),
            4000.0
        );
    }

    #[test]
    fn parse_float_reads_a_leading_number() {
        assert_eq!(
            retry_delay_ms(&headers(&[("retry-after", "7s")]), 2000.0),
            7000.0
        );
    }
}
