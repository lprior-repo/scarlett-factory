use std::collections::BTreeMap;
use std::error::Error;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use reqwest::header::{HeaderName, HeaderValue};

use super::{
    HeaderMap, HttpTransport, MAX_BUFFERED_BODY_BYTES, MAX_SSE_LINE_BYTES, RequestDeadline,
    ResponseBody, STREAM_DEADLINE_MESSAGE, StreamBody, StreamControl, StubClock, TransportError,
    Url, fail_stream_on_deadline,
};
use crate::turn::ResolvedEndpoint;

type TestResult = Result<(), Box<dyn Error>>;
type LineSender = mpsc::SyncSender<Result<String, String>>;

fn channel_body(transport: &HttpTransport) -> Result<(LineSender, StreamBody), Box<dyn Error>> {
    let worker = match &transport.worker {
        Ok(worker) => Arc::clone(worker),
        Err(error) => return Err(std::io::Error::other(error.clone()).into()),
    };
    let (sender, lines) = mpsc::sync_channel(1);
    let control = Arc::new(StreamControl::new(Arc::new(AtomicBool::new(false))));
    let body = StreamBody {
        lines,
        control,
        _owner: worker,
    };
    Ok((sender, body))
}

const RECV: Duration = Duration::from_millis(200);

fn expect_closed(body: &StreamBody) -> TestResult {
    match body.recv_timeout(RECV) {
        Err(mpsc::RecvTimeoutError::Disconnected) => Ok(()),
        other => Err(format!("stream was not closed: {other:?}").into()),
    }
}

fn expect_line(body: &StreamBody, line: &str) -> TestResult {
    match body.recv_timeout(RECV) {
        Ok(Ok(received)) if received == line => Ok(()),
        other => Err(format!("expected line {line:?}, got {other:?}").into()),
    }
}

fn expect_error(body: &StreamBody, message: &str) -> TestResult {
    match body.recv_timeout(RECV) {
        Ok(Err(received)) if received == message => Ok(()),
        other => Err(format!("expected error {message:?}, got {other:?}").into()),
    }
}

#[test]
fn full_channel_deadline_preserves_buffered_line_then_one_error() -> TestResult {
    let transport = HttpTransport::new();
    let (sender, body) = channel_body(&transport)?;
    sender.try_send(Ok("buffered".to_owned()))?;

    fail_stream_on_deadline(&body.control, &sender);
    drop(sender);

    expect_line(&body, "buffered")?;
    expect_error(&body, STREAM_DEADLINE_MESSAGE)?;
    expect_closed(&body)
}

#[test]
fn delivered_deadline_line_is_not_duplicated_on_close() -> TestResult {
    let transport = HttpTransport::new();
    let (sender, body) = channel_body(&transport)?;

    fail_stream_on_deadline(&body.control, &sender);
    drop(sender);

    expect_error(&body, STREAM_DEADLINE_MESSAGE)?;
    expect_closed(&body)
}

#[test]
fn dropped_producer_without_finish_is_an_explicit_failure_once() -> TestResult {
    let transport = HttpTransport::new();
    let (sender, body) = channel_body(&transport)?;
    sender.try_send(Ok("partial".to_owned()))?;
    drop(sender);

    expect_line(&body, "partial")?;
    expect_error(&body, "SSE stream ended before completion")?;
    expect_closed(&body)
}

#[test]
fn finished_stream_closes_without_an_error() -> TestResult {
    let transport = HttpTransport::new();
    let (sender, body) = channel_body(&transport)?;
    sender.try_send(Ok("last".to_owned()))?;
    body.control.finish();
    drop(sender);

    expect_line(&body, "last")?;
    expect_closed(&body)
}

#[test]
fn consumer_stop_closes_without_a_truncation_error() -> TestResult {
    let transport = HttpTransport::new();
    let (sender, body) = channel_body(&transport)?;
    body.stop();
    drop(sender);

    expect_closed(&body)
}

#[test]
fn streaming_backpressure_and_cancel_close_the_peer() -> TestResult {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let url = Url::parse(&format!("http://{}", listener.local_addr()?))?;
    let peer = thread::spawn(move || stalled_event_peer(listener));
    let transport = HttpTransport::new();
    let cancel = Arc::new(AtomicBool::new(false));
    let response = transport.post(
        url.clone(),
        HeaderMap::new(),
        "{}",
        Some(Arc::clone(&cancel)),
    )?;
    let ResponseBody::Stream(stream) = response.body else {
        return Err("expected stream response".into());
    };
    if !wait_until_blocked(&stream.control.blocked_sends) {
        return Err("stream producer did not reach bounded backpressure".into());
    }
    assert_eq!(stream.control.peak_outstanding.load(Ordering::Relaxed), 2);
    cancel.store(true, Ordering::Relaxed);
    peer.join().map_err(|_| "peer thread panicked")??;
    drop(stream);
    drop(transport);
    Ok(())
}

#[test]
fn request_from_tokio_scope_uses_owned_worker() -> TestResult {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let url = Url::parse(&format!("http://{}", listener.local_addr()?))?;
    let peer = thread::spawn(move || one_reply_peer(listener));
    let transport = HttpTransport::new();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let response =
        runtime.block_on(async { transport.post(url.clone(), HeaderMap::new(), "{}", None) })?;
    let ResponseBody::Text(body) = response.body else {
        return Err("expected buffered response".into());
    };
    assert_eq!(response.status, 200);
    assert_eq!(body, "ok");
    peer.join().map_err(|_| "peer thread panicked")??;
    drop(transport);
    Ok(())
}

#[test]
fn buffered_response_at_limit_is_preserved() -> TestResult {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let url = Url::parse(&format!("http://{}", listener.local_addr()?))?;
    let payload = vec![b'x'; MAX_BUFFERED_BODY_BYTES];
    let peer = thread::spawn(move || {
        buffered_reply_peer(listener, "401 Unauthorized", "application/json", payload)
    });
    let transport = HttpTransport::new();
    let response = transport.post(url.clone(), HeaderMap::new(), "{}", None)?;
    let ResponseBody::Text(body) = response.body else {
        return Err("expected buffered response".into());
    };
    assert_eq!(response.status, 401);
    assert_eq!(body.len(), MAX_BUFFERED_BODY_BYTES);
    peer.join().map_err(|_| "peer thread panicked")??;
    Ok(())
}

#[test]
fn oversized_non_2xx_buffered_response_carries_status_and_error() -> TestResult {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let url = Url::parse(&format!("http://{}", listener.local_addr()?))?;
    let payload = vec![b'x'; MAX_BUFFERED_BODY_BYTES + 1];
    let peer = thread::spawn(move || {
        buffered_reply_peer(listener, "401 Unauthorized", "application/json", payload)
    });
    let transport = HttpTransport::new();
    let response = transport.post(url.clone(), HeaderMap::new(), "{}", None)?;
    assert_eq!(response.status, 401);
    let ResponseBody::Text(body) = response.body else {
        return Err("expected buffered response".into());
    };
    assert!(body.contains("response body exceeds"), "{body}");
    peer.join().map_err(|_| "peer thread panicked")??;
    Ok(())
}

#[test]
fn streaming_line_at_limit_is_accepted() -> TestResult {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let url = Url::parse(&format!("http://{}", listener.local_addr()?))?;
    let mut payload = vec![b'x'; MAX_SSE_LINE_BYTES - 1];
    payload.push(b'\n');
    let peer = thread::spawn(move || {
        buffered_reply_peer(listener, "200 OK", "text/event-stream", payload)
    });
    let transport = HttpTransport::new();
    let cancel = Arc::new(AtomicBool::new(false));
    let response = transport.post(url.clone(), HeaderMap::new(), "{}", Some(cancel))?;
    let ResponseBody::Stream(stream) = response.body else {
        return Err("expected stream response".into());
    };
    let line = stream.recv_timeout(Duration::from_secs(2))??;
    assert_eq!(line.len(), MAX_SSE_LINE_BYTES);
    peer.join().map_err(|_| "peer thread panicked")??;
    Ok(())
}

#[test]
fn streaming_line_over_limit_is_rejected() -> TestResult {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let url = Url::parse(&format!("http://{}", listener.local_addr()?))?;
    let payload = vec![b'x'; MAX_SSE_LINE_BYTES + 1];
    let peer = thread::spawn(move || {
        buffered_reply_peer(listener, "200 OK", "text/event-stream", payload)
    });
    let transport = HttpTransport::new();
    let cancel = Arc::new(AtomicBool::new(false));
    let response = transport.post(url.clone(), HeaderMap::new(), "{}", Some(cancel))?;
    let ResponseBody::Stream(stream) = response.body else {
        return Err("expected stream response".into());
    };
    let error = match stream.recv_timeout(Duration::from_secs(2))? {
        Err(error) => error,
        Ok(_) => return Err("oversized SSE line was accepted".into()),
    };
    assert!(error.contains("SSE line exceeds"));
    peer.join().map_err(|_| "peer thread panicked")??;
    Ok(())
}

#[test]
fn stream_deadline_bounds_a_stalled_stream() -> TestResult {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let url = Url::parse(&format!("http://{}", listener.local_addr()?))?;
    let peer = thread::spawn(move || stalled_stream_peer(listener));
    let transport = HttpTransport::new();
    let worker = match &transport.worker {
        Ok(worker) => Arc::clone(worker),
        Err(error) => return Err(std::io::Error::other(error.clone()).into()),
    };
    let deadline = RequestDeadline::after(Duration::from_secs(1))?;
    let response = transport.post_with_deadline(
        url,
        HeaderMap::new(),
        "{}",
        Some(Arc::new(AtomicBool::new(false))),
        deadline,
    )?;
    let ResponseBody::Stream(stream) = response.body else {
        return Err("expected stream response".into());
    };
    let error = match stream.recv_timeout(Duration::from_secs(5))? {
        Err(error) => error,
        Ok(line) => return Err(format!("stalled stream delivered a line: {line}").into()),
    };
    assert!(error.contains("SSE stream exceeds"), "{error}");
    if !wait_for_count(&worker.completed, 1) {
        return Err("worker did not finish the bounded stream task".into());
    }
    stream.stop();
    drop(stream);
    drop(worker);
    drop(transport);
    peer.join().map_err(|_| "peer thread panicked")??;
    Ok(())
}

#[test]
fn cancelling_a_queued_post_prevents_its_network_request() -> TestResult {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let url = Url::parse(&format!("http://{}", listener.local_addr()?))?;
    let (first_seen, first_seen_rx) = mpsc::sync_channel(1);
    let (release, release_rx) = mpsc::channel();
    let peer = thread::spawn(move || queued_cancel_peer(listener, first_seen, release_rx));
    let transport = Arc::new(HttpTransport::new());
    let worker = match &transport.worker {
        Ok(worker) => Arc::clone(worker),
        Err(error) => return Err(std::io::Error::other(error.clone()).into()),
    };
    let first_transport = Arc::clone(&transport);
    let first_url = url.clone();
    let first =
        thread::spawn(move || first_transport.post(first_url, HeaderMap::new(), "{}", None));
    first_seen_rx.recv_timeout(Duration::from_secs(2))?;
    let cancel = Arc::new(AtomicBool::new(false));
    let second_transport = Arc::clone(&transport);
    let second_url = url.clone();
    let second_cancel = Arc::clone(&cancel);
    let second = thread::spawn(move || {
        second_transport.post(second_url, HeaderMap::new(), "{}", Some(second_cancel))
    });
    if !wait_for_count(&worker.submitted, 2) {
        return Err("second request was not queued".into());
    }
    cancel.store(true, Ordering::Relaxed);
    match second
        .join()
        .map_err(|_| "second request thread panicked")?
    {
        Err(TransportError::Cancelled) => {}
        Err(error) => return Err(error.into()),
        Ok(_) => return Err("cancelled queued request returned a response".into()),
    }
    release.send(())?;
    let first_response = first
        .join()
        .map_err(|_| "first request thread panicked")??;
    let ResponseBody::Text(body) = first_response.body else {
        return Err("expected buffered response".into());
    };
    assert_eq!(body, "ok");
    assert!(!peer.join().map_err(|_| "peer thread panicked")??);
    if !wait_for_count(&worker.completed, 2) {
        return Err("worker did not finish the cancelled queued request".into());
    }
    drop(worker);
    drop(transport);
    Ok(())
}

#[test]
fn given_backpressure_when_deadline_expires_then_queued_request_never_reaches_peer() -> TestResult {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let url = Url::parse(&format!("http://{}", listener.local_addr()?))?;
    let (finish, finish_rx) = mpsc::channel();
    let peer = thread::spawn(move || queued_expiry_peer(listener, finish_rx));
    let transport = Arc::new(HttpTransport::new());
    let worker = match &transport.worker {
        Ok(worker) => Arc::clone(worker),
        Err(error) => return Err(std::io::Error::other(error.clone()).into()),
    };
    let cancel = Arc::new(AtomicBool::new(false));
    let response = transport.post(
        url.clone(),
        HeaderMap::new(),
        "{}",
        Some(Arc::clone(&cancel)),
    )?;
    let ResponseBody::Stream(stream) = response.body else {
        return Err("expected the first response to be a stream".into());
    };
    if !wait_until_blocked(&stream.control.blocked_sends) {
        return Err("stream producer did not reach bounded backpressure".into());
    }

    let clock = Arc::new(StubClock::default());
    let deadline = RequestDeadline::with_stub_clock(Arc::clone(&clock))?;
    let second_transport = Arc::clone(&transport);
    let second_url = url.clone();
    let second = thread::spawn(move || {
        second_transport.post_with_deadline(second_url, HeaderMap::new(), "{}", None, deadline)
    });
    if !wait_for_count(&worker.submitted, 2) {
        return Err("second request was not admitted behind the stalled SSE".into());
    }
    clock.expire();
    match second
        .join()
        .map_err(|_| "second request thread panicked")?
    {
        Err(TransportError::Timeout("request/response")) => {}
        Err(error) => return Err(error.into()),
        Ok(_) => return Err("expired queued request returned a response".into()),
    }

    stream.stop();
    drop(stream);
    if !wait_for_count(&worker.completed, 2) {
        return Err("worker did not finish the expired queued request".into());
    }
    finish.send(())?;
    assert!(!peer.join().map_err(|_| "peer thread panicked")??);
    drop(worker);
    drop(transport);
    Ok(())
}

#[test]
fn pre_canceled_post_never_reaches_the_peer() -> TestResult {
    let transport = HttpTransport::new();
    let worker = match &transport.worker {
        Ok(worker) => Arc::clone(worker),
        Err(error) => return Err(std::io::Error::other(error.clone()).into()),
    };
    let url = Url::parse("http://127.0.0.1:1/")?;
    let cancel = Arc::new(AtomicBool::new(true));
    match transport.post(url, HeaderMap::new(), "{}", Some(cancel)) {
        Err(TransportError::Cancelled) => {}
        Err(error) => return Err(error.into()),
        Ok(_) => return Err("pre-canceled post returned a response".into()),
    }
    assert_eq!(worker.submitted.load(Ordering::Relaxed), 0);
    drop(worker);
    drop(transport);
    Ok(())
}

#[test]
fn url_credentials_are_redacted_from_transport_errors() -> TestResult {
    let transport = HttpTransport::new();
    let url = Url::parse("http://user:pass@127.0.0.1:1/")?;
    let result = transport.post(url, HeaderMap::new(), "{}", None);
    let error = match result {
        Err(TransportError::Failure(error)) => error,
        Err(error) => return Err(error.into()),
        Ok(_) => return Err("expected a connection failure".into()),
    };
    let text = error.to_string();
    assert!(text.contains("http://127.0.0.1:1/"), "{text}");
    assert!(!text.contains("user:pass"), "{text}");
    Ok(())
}

#[test]
fn post_does_not_follow_redirects_or_forward_to_redirect_target() -> TestResult {
    let target_listener = TcpListener::bind("127.0.0.1:0")?;
    target_listener.set_nonblocking(true)?;
    let target_url = format!("http://{}", target_listener.local_addr()?);
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let url = Url::parse(&format!("http://{}", listener.local_addr()?))?;
    let peer = thread::spawn(move || redirect_reply_peer(listener, &target_url));
    let transport = HttpTransport::new();

    let response = transport.post(url, HeaderMap::new(), "{}", None)?;
    let ResponseBody::Text(body) = response.body else {
        return Err("expected buffered redirect response".into());
    };
    assert_eq!(response.status, 302);
    assert_eq!(body, "redirect");
    match target_listener.accept() {
        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {}
        Ok(_) => return Err("redirect target received a forwarded request".into()),
        Err(error) => return Err(error.into()),
    }
    peer.join().map_err(|_| "peer thread panicked")??;
    drop(transport);
    Ok(())
}

#[test]
fn resolved_endpoint_headers_reach_the_peer() -> TestResult {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let base_url = format!("http://{}", listener.local_addr()?);
    let (seen, seen_rx) = mpsc::sync_channel(1);
    let peer = thread::spawn(move || header_capturing_peer(listener, seen));
    let transport = HttpTransport::new();
    let endpoint = ResolvedEndpoint::resolve(&base_url, "/v1/chat/completions")?
        .with_header(
            HeaderName::from_static("authorization"),
            HeaderValue::from_str("Basic dXNlcjpwYXNz")?,
        )
        .with_header(
            HeaderName::from_static("x-tenant"),
            HeaderValue::from_str("acme")?,
        );
    let response = transport.post(
        endpoint.url().clone(),
        endpoint.headers().clone(),
        "{}",
        None,
    )?;
    let ResponseBody::Text(body) = response.body else {
        return Err("expected buffered response".into());
    };
    assert_eq!(response.status, 200);
    assert_eq!(body, "ok");
    let headers = seen_rx.recv_timeout(Duration::from_secs(2))?;
    assert_eq!(
        headers.get("authorization").map(String::as_str),
        Some("Basic dXNlcjpwYXNz")
    );
    assert_eq!(headers.get("x-tenant").map(String::as_str), Some("acme"));
    peer.join().map_err(|_| "peer thread panicked")??;
    drop(transport);
    Ok(())
}

#[test]
fn post_buffered_reads_the_whole_body_with_cancel_armed() -> TestResult {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let url = Url::parse(&format!("http://{}", listener.local_addr()?))?;
    let payload = br#"{"choices":[{"message":{"content":"ok"}}]}"#.to_vec();
    let peer = thread::spawn(move || {
        buffered_reply_peer(listener, "200 OK", "text/event-stream", payload)
    });
    let transport = HttpTransport::new();
    let cancel = Arc::new(AtomicBool::new(false));
    let response = transport.post_buffered(url, HeaderMap::new(), "{}", Some(cancel))?;
    let ResponseBody::Text(body) = response.body else {
        return Err("expected buffered response".into());
    };
    assert_eq!(response.status, 200);
    assert_eq!(body, r#"{"choices":[{"message":{"content":"ok"}}]}"#);
    peer.join().map_err(|_| "peer thread panicked")??;
    Ok(())
}

fn wait_for_count(counter: &AtomicUsize, target: usize) -> bool {
    let deadline = Instant::now() + Duration::from_secs(2);
    while counter.load(Ordering::Relaxed) < target && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(1));
    }
    counter.load(Ordering::Relaxed) >= target
}

fn wait_until_blocked(blocked_sends: &AtomicUsize) -> bool {
    let deadline = Instant::now() + Duration::from_secs(2);
    while blocked_sends.load(Ordering::Relaxed) == 0 && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(1));
    }
    blocked_sends.load(Ordering::Relaxed) > 0
}

fn stalled_event_peer(listener: TcpListener) -> std::io::Result<()> {
    let (stream, _) = listener.accept()?;
    let mut reader = BufReader::new(stream);
    read_request(&mut reader)?;
    let mut stream = reader.into_inner();
    stream.set_read_timeout(Some(Duration::from_secs(2)))?;
    let payload = b"data: {\"id\":\"one\"}\n\ndata: {\"id\":\"two\"}\n\n";
    write!(
        stream,
        "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ntransfer-encoding: chunked\r\nconnection: keep-alive\r\n\r\n{:X}\r\n",
        payload.len()
    )?;
    stream.write_all(payload)?;
    stream.write_all(b"\r\n")?;
    stream.flush()?;
    let mut byte = [0_u8; 1];
    match stream.read(&mut byte) {
        Ok(0) => Ok(()),
        Ok(_) => Err(std::io::Error::other("client sent unexpected request data")),
        Err(error)
            if matches!(
                error.kind(),
                std::io::ErrorKind::ConnectionReset
                    | std::io::ErrorKind::BrokenPipe
                    | std::io::ErrorKind::UnexpectedEof
            ) =>
        {
            Ok(())
        }
        Err(error) => Err(error),
    }
}

fn stalled_stream_peer(listener: TcpListener) -> std::io::Result<()> {
    let (stream, _) = listener.accept()?;
    let mut reader = BufReader::new(stream);
    read_request(&mut reader)?;
    let mut stream = reader.into_inner();
    stream.write_all(
        b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ntransfer-encoding: chunked\r\nconnection: keep-alive\r\n\r\n",
    )?;
    stream.flush()?;
    thread::sleep(Duration::from_secs(2));
    let mut byte = [0_u8; 1];
    let _ = stream.read(&mut byte);
    Ok(())
}

fn one_reply_peer(listener: TcpListener) -> std::io::Result<()> {
    let (stream, _) = listener.accept()?;
    let mut reader = BufReader::new(stream);
    read_request(&mut reader)?;
    let mut stream = reader.into_inner();
    stream.write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 2\r\nconnection: close\r\n\r\nok")?;
    stream.flush()
}

fn buffered_reply_peer(
    listener: TcpListener,
    status: &str,
    content_type: &str,
    payload: Vec<u8>,
) -> std::io::Result<()> {
    let (stream, _) = listener.accept()?;
    let mut reader = BufReader::new(stream);
    read_request(&mut reader)?;
    let mut stream = reader.into_inner();
    write!(
        stream,
        "HTTP/1.1 {status}\r\ncontent-type: {content_type}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
        payload.len()
    )?;
    stream.write_all(&payload)?;
    stream.flush()
}

fn queued_cancel_peer(
    listener: TcpListener,
    first_seen: mpsc::SyncSender<()>,
    release: mpsc::Receiver<()>,
) -> std::io::Result<bool> {
    let (stream, _) = listener.accept()?;
    let mut reader = BufReader::new(stream);
    read_request(&mut reader)?;
    let mut stream = reader.into_inner();
    first_seen.send(()).map_err(std::io::Error::other)?;
    release
        .recv_timeout(Duration::from_secs(2))
        .map_err(std::io::Error::other)?;
    stream.write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 2\r\nconnection: close\r\n\r\nok")?;
    stream.flush()?;
    listener.set_nonblocking(true)?;
    let deadline = Instant::now() + Duration::from_secs(1);
    while Instant::now() < deadline {
        match listener.accept() {
            Ok((stream, _)) => {
                let mut reader = BufReader::new(stream);
                read_request(&mut reader)?;
                let mut stream = reader.into_inner();
                stream.write_all(
                    b"HTTP/1.1 200 OK\r\ncontent-length: 2\r\nconnection: close\r\n\r\nok",
                )?;
                stream.flush()?;
                return Ok(true);
            }
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(1));
            }
            Err(error) => return Err(error),
        }
    }
    Ok(false)
}

fn queued_expiry_peer(listener: TcpListener, finish: mpsc::Receiver<()>) -> std::io::Result<bool> {
    let (stream, _) = listener.accept()?;
    let mut reader = BufReader::new(stream);
    read_request(&mut reader)?;
    let mut stream = reader.into_inner();
    let payload = b"data: {\"id\":\"one\"}\n\ndata: {\"id\":\"two\"}\n\n";
    write!(
        stream,
        "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ntransfer-encoding: chunked\r\nconnection: keep-alive\r\n\r\n{:X}\r\n",
        payload.len()
    )?;
    stream.write_all(payload)?;
    stream.write_all(b"\r\n")?;
    stream.flush()?;
    listener.set_nonblocking(true)?;
    let deadline = Instant::now() + Duration::from_secs(2);
    let mut second_seen = false;
    loop {
        match finish.try_recv() {
            Ok(()) | Err(mpsc::TryRecvError::Disconnected) => return Ok(second_seen),
            Err(mpsc::TryRecvError::Empty) => {}
        }
        match listener.accept() {
            Ok((stream, _)) => {
                second_seen = true;
                let mut reader = BufReader::new(stream);
                read_request(&mut reader)?;
                let mut stream = reader.into_inner();
                stream.write_all(
                    b"HTTP/1.1 200 OK\r\ncontent-length: 2\r\nconnection: close\r\n\r\nok",
                )?;
                stream.flush()?;
            }
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {}
            Err(error) => return Err(error),
        }
        if Instant::now() >= deadline {
            return Err(std::io::Error::other("test did not signal peer completion"));
        }
        thread::sleep(Duration::from_millis(1));
    }
}

fn read_request(reader: &mut BufReader<TcpStream>) -> std::io::Result<()> {
    let mut content_length = 0_usize;
    loop {
        let mut line = String::new();
        let read = reader.read_line(&mut line)?;
        if read == 0 {
            return Err(std::io::Error::other(
                "client closed before request headers",
            ));
        }
        if line.trim_end().is_empty() {
            break;
        }
        if let Some((name, value)) = line.split_once(':')
            && name.eq_ignore_ascii_case("content-length")
        {
            content_length = value
                .trim()
                .parse::<usize>()
                .map_err(std::io::Error::other)?;
        }
    }
    let mut body = vec![0_u8; content_length];
    reader.read_exact(&mut body)
}

fn redirect_reply_peer(listener: TcpListener, target_url: &str) -> std::io::Result<()> {
    let (stream, _) = listener.accept()?;
    let mut reader = BufReader::new(stream);
    read_request(&mut reader)?;
    let mut stream = reader.into_inner();
    write!(
        stream,
        "HTTP/1.1 302 Found\r\nlocation: {target_url}\r\ncontent-length: 8\r\nconnection: close\r\n\r\nredirect"
    )?;
    stream.flush()
}


fn header_capturing_peer(
    listener: TcpListener,
    seen: mpsc::SyncSender<BTreeMap<String, String>>,
) -> std::io::Result<()> {
    let (stream, _) = listener.accept()?;
    let mut reader = BufReader::new(stream);
    let headers = read_request_headers(&mut reader)?;
    seen.send(headers).map_err(std::io::Error::other)?;
    let mut stream = reader.into_inner();
    stream.write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 2\r\nconnection: close\r\n\r\nok")?;
    stream.flush()
}

fn read_request_headers(
    reader: &mut BufReader<TcpStream>,
) -> std::io::Result<BTreeMap<String, String>> {
    let mut headers = BTreeMap::new();
    let mut content_length = 0_usize;
    loop {
        let mut line = String::new();
        let read = reader.read_line(&mut line)?;
        if read == 0 {
            return Err(std::io::Error::other(
                "client closed before request headers",
            ));
        }
        if line.trim_end().is_empty() {
            break;
        }
        if let Some((name, value)) = line.split_once(':') {
            let name = name.trim().to_ascii_lowercase();
            let value = value.trim().to_owned();
            if name == "content-length" {
                content_length = value.parse().map_err(std::io::Error::other)?;
            }
            headers.insert(name, value);
        }
    }
    let mut body = vec![0_u8; content_length];
    reader.read_exact(&mut body)?;
    Ok(headers)
}
