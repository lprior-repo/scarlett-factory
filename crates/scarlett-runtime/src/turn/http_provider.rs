use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::RecvTimeoutError;
use std::time::Duration;

use tokio::sync::{OwnedSemaphorePermit, Semaphore};

use reqwest::header::{HeaderName, HeaderValue};
use serde_json::Value;

use crate::turn::controller_chat::{
    AsyncChatProvider, AsyncChatReply, CancelFlag, ChatChunkStream, ChatProvider, ChatReply,
    TurnFuture,
};
use crate::turn::http_transport::{
    HttpResponse, HttpTransport, MAX_SSE_EVENT_BYTES, ResponseBody, StreamBody, TransportError,
};
use crate::turn::provider_endpoint::SCARLETT_USER_AGENT;
use crate::turn::{FactoryError, ResolvedEndpoint};

const CANCEL_POLL: Duration = Duration::from_millis(20);
const MAX_PROVIDER_REQUESTS: usize = 16;

pub struct HttpChatProvider {
    transport: HttpTransport,
    endpoint: ResolvedEndpoint,
    requests: Arc<Semaphore>,
}

impl HttpChatProvider {
    pub fn new(base_url: &str, api_key: &str) -> Result<Self, FactoryError> {
        Ok(Self::with_endpoint(openai_endpoint(base_url, api_key)?))
    }

    pub fn with_endpoint(endpoint: ResolvedEndpoint) -> Self {
        Self {
            transport: HttpTransport::new(),
            endpoint,
            requests: Arc::new(Semaphore::new(MAX_PROVIDER_REQUESTS)),
        }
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
        if cancel.load(Ordering::Relaxed) {
            return Ok(empty_chat_stream());
        }
        self.post(&payload, cancel)
    }
}

impl AsyncChatProvider for HttpChatProvider {
    fn stream<'a>(
        &'a self,
        body: &'a Value,
        cancel: &'a CancelFlag,
    ) -> TurnFuture<'a, Result<AsyncChatReply, FactoryError>> {
        Box::pin(async move {
            let permit = tokio::select! {
                _ = wait_for_cancel(cancel) => return Ok(empty_async_chat_stream()),
                result = Arc::clone(&self.requests).acquire_owned() => result
                    .map_err(|_| FactoryError::new("provider request capacity closed"))?,
            };
            if cancel.load(Ordering::Relaxed) {
                return Ok(empty_async_chat_stream());
            }
            let payload = serde_json::to_string(body)
                .map_err(|error| FactoryError::new(format!("request body: {error}")))?;
            let transport = self.transport.clone();
            let url = self.endpoint.url().clone();
            let headers = self.endpoint.headers().clone();
            let provider_cancel = Arc::new(AtomicBool::new(false));
            let mut request_guard = RequestCancelGuard::new(Arc::clone(&provider_cancel));
            let request_cancel = Arc::clone(&provider_cancel);
            let request = tokio::task::spawn_blocking(move || {
                let response = transport.post(url, headers, &payload, Some(request_cancel));
                (response, provider_cancel, permit)
            });
            let result = tokio::select! {
                _ = wait_for_cancel(cancel) => {
                    return Ok(empty_async_chat_stream());
                }
                result = request => result
                    .map_err(|error| FactoryError::new(format!("provider request worker: {error}")))?,
            };
            request_guard.disarm();
            let (response, provider_cancel, permit) = result;
            async_reply(&self.endpoint, cancel, response, provider_cancel, permit)
        })
    }
}

fn async_reply(
    endpoint: &ResolvedEndpoint,
    cancel: &CancelFlag,
    response: Result<HttpResponse, TransportError>,
    provider_cancel: Arc<AtomicBool>,
    permit: OwnedSemaphorePermit,
) -> Result<AsyncChatReply, FactoryError> {
    let cancel_bridge = CancelBridge::new(Arc::clone(cancel), Arc::clone(&provider_cancel));
    if cancel.load(Ordering::Relaxed) {
        provider_cancel.store(true, Ordering::Relaxed);
    }
    let response = match response {
        Ok(response) => response,
        Err(TransportError::Cancelled) => {
            drop(permit);
            return Ok(empty_async_chat_stream());
        }
        Err(error) => {
            drop(permit);
            return Err(error.into_factory_error());
        }
    };
    if cancel.load(Ordering::Relaxed) {
        drop(permit);
        return Ok(empty_async_chat_stream());
    }
    let status = response.status;
    let headers = response.headers;
    match response.body {
        ResponseBody::Stream(stream) => Ok(stream_async_reply(
            stream,
            provider_cancel,
            permit,
            cancel_bridge,
        )),
        ResponseBody::Text(body) => {
            drop(permit);
            buffered_async_reply(endpoint, status, headers, body)
        }
    }
}

fn buffered_async_reply(
    endpoint: &ResolvedEndpoint,
    status: u16,
    headers: std::collections::BTreeMap<String, String>,
    body: String,
) -> Result<AsyncChatReply, FactoryError> {
    if (200..300).contains(&status) {
        Err(FactoryError::new("transport: expected streaming response"))
    } else {
        Ok(AsyncChatReply::Status {
            status,
            url: endpoint.redacted_url(),
            headers,
            body,
        })
    }
}

fn stream_async_reply(
    stream: StreamBody,
    provider_cancel: Arc<AtomicBool>,
    permit: OwnedSemaphorePermit,
    cancel_bridge: CancelBridge,
) -> AsyncChatReply {
    let chunks = SseChunks::new(stream, Arc::clone(&provider_cancel));
    let (sender, receiver) = tokio::sync::mpsc::channel(1);
    tokio::task::spawn_blocking(move || {
        for item in chunks {
            if sender.blocking_send(item).is_err() {
                break;
            }
        }
    });
    let stream = futures::stream::unfold(
        (
            receiver,
            permit,
            cancel_bridge,
            CancelOnDrop(provider_cancel),
        ),
        |(mut receiver, permit, bridge, cancel_on_drop)| async move {
            tokio::select! {
                item = receiver.recv() => item.map(|item| {
                    (item, (receiver, permit, bridge, cancel_on_drop))
                }),
                _ = wait_for_cancel(&bridge.caller) => {
                    bridge.provider.store(true, Ordering::Relaxed);
                    None
                }
            }
        },
    );
    let stream: ChatChunkStream = Box::pin(stream);
    AsyncChatReply::Stream(stream)
}

fn empty_chat_stream() -> ChatReply {
    ChatReply::Stream(Box::new(std::iter::empty()))
}

fn empty_async_chat_stream() -> AsyncChatReply {
    AsyncChatReply::Stream(Box::pin(futures::stream::empty()))
}

struct RequestCancelGuard {
    cancel: Arc<AtomicBool>,
    armed: bool,
}

impl RequestCancelGuard {
    fn new(cancel: Arc<AtomicBool>) -> Self {
        Self {
            cancel,
            armed: true,
        }
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for RequestCancelGuard {
    fn drop(&mut self) {
        if self.armed {
            self.cancel.store(true, Ordering::Relaxed);
        }
    }
}

struct CancelBridge {
    caller: CancelFlag,
    provider: Arc<AtomicBool>,
}

struct CancelOnDrop(Arc<AtomicBool>);

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

impl CancelBridge {
    fn new(caller: CancelFlag, provider: Arc<AtomicBool>) -> Self {
        Self { caller, provider }
    }
}

async fn wait_for_cancel(cancel: &CancelFlag) {
    while !cancel.load(Ordering::Relaxed) {
        tokio::time::sleep(CANCEL_POLL).await;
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
            let value = match value.strip_prefix(' ') {
                Some(stripped) => stripped,
                None => value,
            };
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
    use std::collections::BTreeMap;
    use std::io::{BufRead, Write};
    use std::net::TcpListener;
    use std::sync::Arc;
    use std::sync::atomic::AtomicBool;
    use std::thread;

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
    fn buffered_async_replies_preserve_error_status_and_body() {
        let endpoint =
            ResolvedEndpoint::resolve("http://provider.test/v1", "/chat/completions").unwrap();
        for (status, body) in [
            (429, r#"{"error":"rate limited"}"#),
            (500, "upstream unavailable"),
        ] {
            let headers = BTreeMap::from([("retry-after".to_owned(), "30".to_owned())]);
            let reply =
                buffered_async_reply(&endpoint, status, headers.clone(), body.to_owned()).unwrap();
            let AsyncChatReply::Status {
                status: actual_status,
                url,
                headers: actual_headers,
                body: actual_body,
            } = reply
            else {
                panic!("expected an error status reply");
            };
            assert_eq!(actual_status, status);
            assert_eq!(url, endpoint.redacted_url());
            assert_eq!(actual_headers, headers);
            assert_eq!(actual_body, body);
        }
    }

    #[tokio::test]
    async fn async_provider_returns_bounded_stream_chunks() {
        let payload = concat!(
            "data: {\"id\":\"fixture\",\"choices\":[{\"delta\":{\"content\":\"hello\"},\"finish_reason\":null}]}\n\n",
            "data: [DONE]\n\n",
        );
        let (base, server) = serve_done(payload.to_owned());
        let provider = HttpChatProvider::new(&base, "test-key").unwrap();
        let cancel: CancelFlag = Arc::new(AtomicBool::new(false));
        let reply = AsyncChatProvider::stream(&provider, &json!({"model": "m"}), &cancel)
            .await
            .unwrap();
        let AsyncChatReply::Stream(mut chunks) = reply else {
            panic!("expected an async stream reply");
        };
        use futures::StreamExt;
        let first = chunks.next().await.unwrap().unwrap();
        assert_eq!(first["choices"][0]["delta"]["content"], "hello");
        assert!(chunks.next().await.is_none());
        server.join().unwrap();
    }

    #[test]
    fn done_sentinel_tolerates_surrounding_whitespace() {
        for payload in ["data: [DONE] \n\n", "data:[DONE]\n\n", "data: [DONE]\n\n"] {
            let (base, server) = serve_done(payload.to_owned());
            let provider = HttpChatProvider::new(&base, "test-key").unwrap();
            let cancel: CancelFlag = Arc::new(AtomicBool::new(false));
            let reply = ChatProvider::stream(&provider, &json!({"model": "m"}), &cancel)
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
