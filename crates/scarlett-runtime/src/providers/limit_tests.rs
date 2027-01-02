use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use futures::StreamExt;
use rig_core::http_client::{self, Bytes, HttpClientExt, Request, RequestBody, Response, ResponseBody};

use rig_core::wire::Mode;

use super::http_transport::{MAX_BUFFERED_BODY_BYTES, RequestLimits, SessionHeaderClient};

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
        request: Request<RequestBody>,
    ) -> impl Future<Output = Result<Response<ResponseBody>, http_client::Error>> + 'static {
        let this = self.clone();
        let streaming = request.extensions().get::<Mode>() == Some(&Mode::Streaming);
        async move {
            if !streaming {
                return Ok(Response::new(ResponseBody::Complete(this.buffered)));
            }
            let streamed = this.streamed
                .ok_or_else(|| http_client::Error::permanent("streaming fixture absent"))?;
            let body = ResponseBody::stream(futures::stream::iter([Ok(streamed)]).chain(
                futures::stream::once(async move {
                    this.release.notified().await;
                    Ok(Bytes::new())
                }),
            ));
            Response::builder()
                .header("content-type", "text/event-stream")
                .body(body)
                .map_err(http_client::Error::Protocol)
        }
    }
}

fn request(mode: Mode) -> Request<RequestBody> {
    let mut request = Request::new(RequestBody::Bytes(Bytes::new()));
    request.extensions_mut().insert(mode);
    request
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
        .send(request(Mode::Unary))
        .await?
        .into_body()
        .read_all()
        .await?;
    assert_eq!(delivered.len(), MAX_BUFFERED_BODY_BYTES);

    let over_limit = SessionHeaderClient::with_limits(
        StubTransport::buffered(vec![b'x'; MAX_BUFFERED_BODY_BYTES + 1]),
        tiny_limits(2),
    );
    let error = over_limit
        .send(request(Mode::Unary))
        .await?
        .into_body()
        .read_all()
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
    let response = client.send(request(Mode::Streaming)).await?;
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
    let first = client.send(request(Mode::Unary)).await?;
    let second = client.send(request(Mode::Unary));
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
    let first = client.send(request(Mode::Unary)).await?;
    drop(first.into_body());
    let bytes = client
        .send(request(Mode::Unary))
        .await?
        .into_body()
        .read_all()
        .await?;
    assert_eq!(bytes, Bytes::from_static(b"ok"));
    Ok(())
}
