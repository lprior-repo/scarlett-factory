use std::sync::Arc;
use std::time::Duration;

use futures::StreamExt;
use rig_core::http_client::{
    self, BoxedStream, Bytes, HttpClientExt, LazyBody, MultipartForm, Request, Response,
    StreamingResponse,
};

use super::*;

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[derive(Clone)]
struct StubTransport {
    buffered: Bytes,
    streamed: Option<Bytes>,
    release: Arc<tokio::sync::Notify>,
}

impl StubTransport {
    fn buffered(payload: impl Into<Bytes>) -> Self {
        Self {
            buffered: payload.into(),
            streamed: None,
            release: Arc::new(tokio::sync::Notify::new()),
        }
    }

    fn streamed(payload: impl Into<Bytes>, release: Arc<tokio::sync::Notify>) -> Self {
        Self {
            buffered: Bytes::new(),
            streamed: Some(payload.into()),
            release,
        }
    }
}

impl HttpClientExt for StubTransport {
    fn send(
        &self,
        _: Request<Bytes>,
    ) -> impl Future<Output = http_client::Result<Response<LazyBody>>> + 'static {
        let body: LazyBody = Box::pin(std::future::ready(Ok(self.buffered.clone())));
        async move { Ok(Response::new(body)) }
    }

    fn send_multipart(
        &self,
        _: Request<MultipartForm>,
    ) -> impl Future<Output = http_client::Result<Response<LazyBody>>> + 'static {
        async { panic!("fixture does not support multipart") }
    }

    async fn send_streaming(&self, _: Request<Bytes>) -> http_client::Result<StreamingResponse> {
        let release = Arc::clone(&self.release);
        let streamed = self
            .streamed
            .clone()
            .ok_or_else(|| http_client::Error::permanent("streaming fixture absent"))?;
        let body: BoxedStream = Box::pin(futures::stream::iter([Ok(streamed)]).chain(
            futures::stream::once(async move {
                release.notified().await;
                Ok(Bytes::new())
            }),
        ));
        Response::builder()
            .header("content-type", "text/event-stream")
            .body(body)
            .map_err(http_client::Error::Protocol)
    }
}

fn tiny_limits(permits: usize) -> RequestLimits {
    RequestLimits::new(permits, Duration::from_millis(50), MAX_BUFFERED_BODY_BYTES)
}

#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn buffered_body_at_limit_is_delivered_and_over_limit_is_rejected() -> TestResult {
    let at_limit = SessionHeaderClient::with_limits(
        StubTransport::buffered(vec![b'x'; MAX_BUFFERED_BODY_BYTES]),
        tiny_limits(2),
    );
    let delivered = at_limit
        .send(Request::new(Bytes::new()))
        .await?
        .into_body()
        .await?;
    assert_eq!(delivered.len(), MAX_BUFFERED_BODY_BYTES);

    let over_limit = SessionHeaderClient::with_limits(
        StubTransport::buffered(vec![b'x'; MAX_BUFFERED_BODY_BYTES + 1]),
        tiny_limits(2),
    );
    let error = over_limit
        .send(Request::new(Bytes::new()))
        .await?
        .into_body()
        .await
        .err()
        .ok_or("oversized buffered body was accepted")?;
    assert!(
        error.to_string().contains("response body exceeds"),
        "{error}"
    );
    Ok(())
}

#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn stalled_stream_hits_total_deadline_once_then_closes() -> TestResult {
    let release = Arc::new(tokio::sync::Notify::new());
    let client = SessionHeaderClient::with_limits(
        StubTransport::streamed(b"data: one\n\n".to_vec(), release),
        tiny_limits(2),
    );
    let response = client.send_streaming(Request::new(Bytes::new())).await?;
    let mut body = response.into_body();
    let first = body.next().await.ok_or("stream closed early")??;
    assert_eq!(first, Bytes::from_static(b"data: one\n\n"));
    let error = body
        .next()
        .await
        .ok_or("deadline did not fail the stalled stream")?
        .err()
        .ok_or("stalled stream stayed open past the deadline")?;
    assert!(
        error.to_string().contains("request/response timed out"),
        "{error}"
    );
    assert!(body.next().await.is_none());
    Ok(())
}

#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn in_flight_limit_queues_the_second_request_until_its_deadline() -> TestResult {
    let client =
        SessionHeaderClient::with_limits(StubTransport::buffered(b"ok".to_vec()), tiny_limits(1));
    let first = client.send(Request::new(Bytes::new())).await?;
    let second = client.send(Request::new(Bytes::new()));
    let error = tokio::time::timeout(Duration::from_secs(60), second)
        .await?
        .err()
        .ok_or("second request was admitted while the first held the only permit")?;
    assert!(
        error.to_string().contains("request/response timed out"),
        "{error}"
    );
    drop(first);
    Ok(())
}

#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn dropping_an_unread_body_releases_its_permit_for_the_next_request() -> TestResult {
    let client =
        SessionHeaderClient::with_limits(StubTransport::buffered(b"ok".to_vec()), tiny_limits(1));
    let first = client.send(Request::new(Bytes::new())).await?;
    drop(first.into_body());
    let bytes = client
        .send(Request::new(Bytes::new()))
        .await?
        .into_body()
        .await?;
    assert_eq!(bytes, Bytes::from_static(b"ok"));
    Ok(())
}
