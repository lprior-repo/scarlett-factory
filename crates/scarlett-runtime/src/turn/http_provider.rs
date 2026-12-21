use std::sync::atomic::Ordering;
use std::sync::mpsc::RecvTimeoutError;
use std::thread;
use std::time::{Duration, Instant};

use reqwest::header::{HeaderName, HeaderValue};
use serde_json::Value;

use crate::turn::controller_chat::{CancelFlag, ChatProvider, ChatReply};
use crate::turn::controller_title::ControllerTitle;
use crate::turn::http_transport::{
    HttpTransport, MAX_SSE_EVENT_BYTES, ResponseBody, StreamBody, TransportError,
};
use crate::turn::provider_endpoint::SCARLETT_USER_AGENT;
use crate::turn::retry::{RetryPolicy, now_epoch_ms};
use crate::turn::{FactoryError, ResolvedEndpoint};

const CANCEL_POLL: Duration = Duration::from_millis(20);

pub struct HttpChatProvider {
    transport: HttpTransport,
    endpoint: ResolvedEndpoint,
}

impl HttpChatProvider {
    pub fn new(base_url: &str, api_key: &str) -> Result<Self, FactoryError> {
        Ok(Self::with_endpoint(openai_endpoint(base_url, api_key)?))
    }

    pub fn with_endpoint(endpoint: ResolvedEndpoint) -> Self {
        Self {
            transport: HttpTransport::new(),
            endpoint,
        }
    }

    pub fn title_generator(&self) -> ControllerTitle {
        ControllerTitle::paired(self.transport.clone(), self.endpoint.clone())
    }

    fn post(&self, payload: &str, cancel: &CancelFlag) -> Result<ChatReply, FactoryError> {
        let response = match self.transport.post(
            self.endpoint.url().clone(),
            self.endpoint.headers().clone(),
            payload,
            Some(cancel.clone()),
        ) {
            Ok(response) => response,
            Err(TransportError::Cancelled) => return Ok(empty_chat_stream()),
            Err(error) => return Err(error.into_factory_error()),
        };
        let status = response.status;
        let headers = response.headers;
        match response.body {
            ResponseBody::Stream(stream) => Ok(ChatReply::Stream(Box::new(SseChunks::new(
                stream,
                cancel.clone(),
            )))),
            ResponseBody::Text(_) if (200..300).contains(&status) => {
                Err(FactoryError::new("transport: expected streaming response"))
            }
            ResponseBody::Text(body) => Ok(ChatReply::Status {
                status,
                url: self.endpoint.redacted_url(),
                headers,
                body,
            }),
        }
    }
}

pub(crate) fn openai_endpoint(
    base_url: &str,
    api_key: &str,
) -> Result<ResolvedEndpoint, FactoryError> {
    let authorization = HeaderValue::from_str(&format!("Bearer {api_key}"))
        .map_err(|error| FactoryError::new(format!("provider authorization: {error}")))?;
    let content_type = HeaderValue::from_str("application/json")
        .map_err(|error| FactoryError::new(format!("provider content type: {error}")))?;
    let user_agent = HeaderValue::from_static(SCARLETT_USER_AGENT);
    Ok(ResolvedEndpoint::resolve(base_url, "/chat/completions")?
        .with_header(HeaderName::from_static("authorization"), authorization)
        .with_header(HeaderName::from_static("content-type"), content_type)
        .with_header(HeaderName::from_static("user-agent"), user_agent))
}

impl ChatProvider for HttpChatProvider {
    fn stream(&self, body: &Value, cancel: &CancelFlag) -> Result<ChatReply, FactoryError> {
        let payload = serde_json::to_string(body)
            .map_err(|e| FactoryError::new(format!("request body: {e}")))?;
        let mut policy = RetryPolicy::new();
        loop {
            if cancel.load(Ordering::Relaxed) {
                return Ok(empty_chat_stream());
            }
            let reply = self.post(&payload, cancel)?;
            if cancel.load(Ordering::Relaxed) {
                return Ok(empty_chat_stream());
            }
            if let ChatReply::Status {
                status, headers, ..
            } = &reply
                && let Some(wait) = policy.wait_after(*status, headers, now_epoch_ms())
            {
                if !wait_for_retry(wait, cancel) {
                    return Ok(empty_chat_stream());
                }
                continue;
            }
            return Ok(reply);
        }
    }
}

fn empty_chat_stream() -> ChatReply {
    ChatReply::Stream(Box::new(std::iter::empty()))
}

fn wait_for_retry(wait: Duration, cancel: &CancelFlag) -> bool {
    let deadline = Instant::now() + wait;
    loop {
        if cancel.load(Ordering::Relaxed) {
            return false;
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return true;
        }
        thread::sleep(remaining.min(CANCEL_POLL));
    }
}

struct SseChunks {
    stream: StreamBody,
    cancel: CancelFlag,
    data: Option<String>,
    event_bytes: usize,
    done: bool,
}
impl SseChunks {
    fn new(stream: StreamBody, cancel: CancelFlag) -> Self {
        Self {
            stream,
            cancel,
            data: None,
            event_bytes: 0,
            done: false,
        }
    }

    fn feed(&mut self, line: &str) -> Option<Result<Value, FactoryError>> {
        self.event_bytes = match self.event_bytes.checked_add(line.len()) {
            Some(bytes) if bytes <= MAX_SSE_EVENT_BYTES => bytes,
            _ => {
                self.data = None;
                self.event_bytes = 0;
                self.done = true;
                self.stream.stop();
                return Some(Err(FactoryError::new(format!(
                    "transport: SSE event exceeds {MAX_SSE_EVENT_BYTES} bytes"
                ))));
            }
        };
        let text = line.trim_end_matches(['\r', '\n']);
        if text.is_empty() {
            self.event_bytes = 0;
            let event = self.data.take()?;
            if event.trim() == "[DONE]" {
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
                self.stream.stop();
                self.done = true;
                return None;
            }
            match self.stream.recv_timeout(CANCEL_POLL) {
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => self.done = true,
                Ok(Err(error)) => {
                    self.done = true;
                    self.stream.stop();
                    return Some(Err(FactoryError::new(format!("transport: {error}"))));
                }
                Ok(Ok(line)) => {
                    if let Some(item) = self.feed(&line) {
                        return Some(item);
                    }
                    if self.done {
                        self.stream.stop();
                    }
                }
            }
        }
        None
    }
}

fn event_value(data: &str) -> Result<Value, FactoryError> {
    serde_json::from_str(data).map_err(|e| FactoryError::new(format!("stream chunk: {e}")))
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead, Write};
    use std::net::TcpListener;
    use std::sync::Arc;
    use std::sync::atomic::AtomicBool;

    use super::*;
    use serde_json::json;

    fn serve_done(payload: String) -> (String, thread::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut reader = std::io::BufReader::new(&stream);
            let mut line = String::new();
            loop {
                line.clear();
                if reader.read_line(&mut line).unwrap_or(0) == 0 || line.trim_end().is_empty() {
                    break;
                }
            }
            let mut stream = reader.into_inner();
            write!(
                stream,
                "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\ncontent-length: {}\r\n\r\n{}",
                payload.len(),
                payload
            )
            .unwrap();
            stream.flush().unwrap();
        });
        (format!("http://{addr}/v1"), server)
    }

    #[test]
    fn done_sentinel_tolerates_surrounding_whitespace() {
        for payload in ["data: [DONE] \n\n", "data:[DONE]\n\n", "data: [DONE]\n\n"] {
            let (base, server) = serve_done(payload.to_owned());
            let provider = HttpChatProvider::new(&base, "test-key").unwrap();
            let cancel: CancelFlag = Arc::new(AtomicBool::new(false));
            let reply = provider
                .stream(&json!({"model": "m"}), &cancel)
                .unwrap_or_else(|error| panic!("{payload:?}: {error:?}"));
            let ChatReply::Stream(chunks) = reply else {
                panic!("{payload:?}: expected a stream reply");
            };
            let received = chunks
                .collect::<Result<Vec<Value>, _>>()
                .unwrap_or_else(|error| panic!("{payload:?}: {error:?}"));
            server.join().unwrap();
            assert!(received.is_empty(), "{payload:?} yielded {received:?}");
        }
    }
}
