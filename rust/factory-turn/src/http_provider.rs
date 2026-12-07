//! The HTTP adapter behind `ChatProvider`: one POST per request to
//! `{base_url}/chat/completions`, with the original's bearer auth and JSON body.
//! A 2xx answer is read lazily as server-sent events, one parsed chunk per
//! event, ending at `data: [DONE]`. A non-2xx answer is returned whole as
//! `ChatReply::Status`, as the controller expects. Only transport failures are
//! errors.
//!
//! Retries follow the original's `retryWithExponentialBackoffRespectingRetryHeaders`
//! (`@mastra/core`): a 408, 409, 429 or 5xx answer is posted again with the same
//! body, at most twice, after a delay that starts at 2000 ms and doubles, unless
//! the `retry-after-ms` or `retry-after` header gives a shorter wait. An HTTP-date
//! `retry-after` is read against the clock (see `retry.rs`).

use std::collections::BTreeMap;
use std::io::{self, BufRead, BufReader, Read};
use std::sync::atomic::Ordering;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::thread;
use std::time::Duration;

use serde_json::Value;

use crate::FactoryError;
use crate::controller_chat::{CancelFlag, ChatProvider, ChatReply};
use crate::retry::{RetryPolicy, now_epoch_ms};

/// How often a stream waiting on the network checks the cancel flag.
const CANCEL_POLL: Duration = Duration::from_millis(20);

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

    fn post(&self, payload: &str, cancel: &CancelFlag) -> Result<ChatReply, FactoryError> {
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
            return Ok(ChatReply::Stream(Box::new(SseChunks::spawn(
                reader,
                cancel.clone(),
            ))));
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
    fn stream(&self, body: &Value, cancel: &CancelFlag) -> Result<ChatReply, FactoryError> {
        let payload = serde_json::to_string(body)
            .map_err(|e| FactoryError::new(format!("request body: {e}")))?;
        let mut policy = RetryPolicy::new();
        loop {
            let reply = self.post(&payload, cancel)?;
            if let ChatReply::Status {
                status, headers, ..
            } = &reply
                && let Some(wait) = policy.wait_after(*status, headers, now_epoch_ms())
            {
                thread::sleep(wait);
                continue;
            }
            return Ok(reply);
        }
    }
}

/// Parses server-sent events lazily. Lines are read on a thread so that a
/// read blocked on the network cannot hold up a cancel: the consumer checks
/// the flag every `CANCEL_POLL`, and a cancelled stream ends with no further
/// chunks. The reader thread itself ends when the body does.
struct SseChunks {
    lines: Receiver<io::Result<String>>,
    cancel: CancelFlag,
    /// The `data:` lines of the event being read, joined with `\n`.
    data: Option<String>,
    done: bool,
}

impl SseChunks {
    fn spawn<R: BufRead + Send + 'static>(mut body: R, cancel: CancelFlag) -> Self {
        let (tx, lines) = mpsc::channel();
        thread::spawn(move || {
            loop {
                let mut line = String::new();
                let item = match body.read_line(&mut line) {
                    Ok(0) => break,
                    Ok(_) => Ok(line),
                    Err(e) => Err(e),
                };
                let failed = item.is_err();
                if tx.send(item).is_err() || failed {
                    break;
                }
            }
        });
        Self {
            lines,
            cancel,
            data: None,
            done: false,
        }
    }

    /// Takes one line. An event completes at its blank line.
    fn feed(&mut self, line: &str) -> Option<Result<Value, FactoryError>> {
        let text = line.trim_end_matches(['\r', '\n']);
        if text.is_empty() {
            // An event cut off before its blank line is discarded, per the SSE spec.
            let event = self.data.take()?;
            if event == "[DONE]" {
                self.done = true;
                return None;
            }
            return Some(event_value(&event));
        }
        if let Some(value) = text.strip_prefix("data:") {
            let value = value.strip_prefix(' ').unwrap_or(value);
            match self.data.as_mut() {
                Some(joined) => {
                    joined.push('\n');
                    joined.push_str(value);
                }
                None => self.data = Some(value.to_owned()),
            }
        }
        None
    }
}

impl Iterator for SseChunks {
    type Item = Result<Value, FactoryError>;

    fn next(&mut self) -> Option<Self::Item> {
        while !self.done {
            if self.cancel.load(Ordering::Relaxed) {
                self.done = true;
                return None;
            }
            match self.lines.recv_timeout(CANCEL_POLL) {
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => self.done = true,
                Ok(Err(e)) => {
                    self.done = true;
                    return Some(Err(FactoryError::new(format!("transport: {e}"))));
                }
                Ok(Ok(line)) => {
                    if let Some(item) = self.feed(&line) {
                        return Some(item);
                    }
                }
            }
        }
        None
    }
}

/// The parsed JSON of one event's data. Data that is not JSON is an error.
fn event_value(data: &str) -> Result<Value, FactoryError> {
    serde_json::from_str(data).map_err(|e| FactoryError::new(format!("stream chunk: {e}")))
}
