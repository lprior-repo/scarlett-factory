use std::collections::BTreeMap;
use std::error::Error;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::thread;
use std::time::Duration;

use bytes::Bytes;
use futures_util::StreamExt;
use serde_json::json;

use crate::turn::FactoryError;
use crate::turn::provider::{AsyncProvider, BodyStream, WireRequest};
use crate::turn::rig_http::RigHttp;

use super::{BoundedStream, MAX_BODY_BYTES};

type TestResult = Result<(), Box<dyn Error>>;

const CHUNK_BYTES: usize = 1024 * 1024;
const DECLARED_OVERSIZE: usize = 9 * 1024 * 1024;

#[tokio::test(start_paused = true)]
async fn trickling_chunks_cannot_extend_the_body_deadline() {
    let inner: BodyStream = Box::pin(futures_util::stream::repeat_with(|| {
        Ok(Bytes::from_static(b"x"))
    }));
    let mut stream = BoundedStream::new(inner, 100, Duration::from_secs(10));
    tokio::time::advance(Duration::from_secs(6)).await;
    assert!(matches!(stream.next().await, Some(Ok(bytes)) if bytes == b"x"[..]));
    tokio::time::advance(Duration::from_secs(5)).await;
    assert!(
        matches!(stream.next().await, Some(Err(error)) if error.to_string().contains("timed out"))
    );
    assert!(stream.next().await.is_none());
}

fn wire() -> WireRequest {
    WireRequest {
        path: "/v1/responses".to_owned(),
        headers: BTreeMap::from([("content-type".to_owned(), "application/json".to_owned())]),
        body: json!({"model": "m", "stream": true}),
    }
}

fn current_thread_runtime() -> Result<tokio::runtime::Runtime, Box<dyn Error>> {
    Ok(tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?)
}

fn assert_exceeds(error: &FactoryError, limit: usize) -> TestResult {
    let message = error.to_string();
    if !message.contains(&format!("exceeds {limit} bytes")) {
        return Err(format!("oversize failure lacks its limit: {message}").into());
    }
    Ok(())
}

#[test]
fn split_frames_reassemble_in_order() -> TestResult {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let base_url = format!("http://{}", listener.local_addr()?);
    let chunks: Vec<Vec<u8>> = vec![b"hello ".to_vec(), b"split ".to_vec(), b"frames".to_vec()];
    let peer_chunks = chunks.clone();
    let peer = thread::spawn(move || streaming_peer(listener, peer_chunks, false));
    let http = RigHttp::new(base_url)?;
    let runtime = current_thread_runtime()?;
    let reply = runtime.block_on(http.send_stream(&wire()))?;
    assert_eq!(reply.status, 200);
    let mut received = Vec::new();
    let mut body = reply.body;
    runtime.block_on(async {
        while let Some(chunk) = body.next().await {
            received.extend_from_slice(&chunk?);
        }
        Ok::<(), Box<dyn Error>>(())
    })?;
    assert_eq!(received, b"hello split frames".to_vec());
    peer.join().map_err(|_| "peer thread panicked")??;
    Ok(())
}

#[test]
fn stream_oversize_fails_explicitly_mid_read() -> TestResult {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let base_url = format!("http://{}", listener.local_addr()?);
    let chunk = vec![b'x'; CHUNK_BYTES];
    let peer_chunks = vec![chunk; 5];
    let peer = thread::spawn(move || streaming_peer(listener, peer_chunks, true));
    let http = RigHttp::new(base_url)?;
    let runtime = current_thread_runtime()?;
    let reply = runtime.block_on(http.send_stream(&wire()))?;
    assert_eq!(reply.status, 200);
    let mut body = reply.body;
    let mut delivered = 0_usize;
    let mut oversize: Option<FactoryError> = None;
    runtime.block_on(async {
        while let Some(item) = body.next().await {
            match item {
                Ok(chunk) => delivered += chunk.len(),
                Err(error) => {
                    oversize = Some(error);
                    break;
                }
            }
        }
        Ok::<(), Box<dyn Error>>(())
    })?;
    let error = oversize.ok_or("oversize stream ended without an explicit failure")?;
    assert_exceeds(&error, MAX_BODY_BYTES)?;
    assert_eq!(
        delivered, MAX_BODY_BYTES,
        "bytes delivered before the explicit oversize failure"
    );
    assert!(
        runtime.block_on(body.next()).is_none(),
        "stream must end cleanly after its one explicit failure"
    );
    // The peer is still writing the bytes past the ceiling. Its socket is only
    // torn down by the reqwest connection task, which a current-thread runtime
    // drives solely while blocked on, so join the peer from inside it.
    drop(body);
    runtime
        .block_on(async { tokio::task::spawn_blocking(move || peer.join()).await })?
        .map_err(|_| "peer thread panicked")??;
    Ok(())
}

#[test]
fn stream_declared_oversize_rejected_before_body_read() -> TestResult {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let base_url = format!("http://{}", listener.local_addr()?);
    let peer = thread::spawn(move || declared_oversize_peer(listener));
    let http = RigHttp::with_timeouts(
        base_url,
        Duration::from_secs(2),
        Duration::from_secs(2),
        Duration::from_millis(500),
    )?;
    let result = current_thread_runtime()?.block_on(http.send_stream(&wire()));
    match result {
        Err(error) => {
            let message = error.to_string();
            if message.contains("timed out") {
                return Err(
                    format!("declared oversize was mistaken for a stall: {message}").into(),
                );
            }
            assert_exceeds(&error, MAX_BODY_BYTES)?;
        }
        Ok(_) => return Err("declared oversize stream was accepted".into()),
    }
    peer.join().map_err(|_| "peer thread panicked")??;
    Ok(())
}

#[test]
fn stream_stall_times_out_per_chunk() -> TestResult {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let base_url = format!("http://{}", listener.local_addr()?);
    let peer = thread::spawn(move || stalled_stream_peer(listener));
    let http = RigHttp::with_timeouts(
        base_url,
        Duration::from_secs(2),
        Duration::from_secs(2),
        Duration::from_millis(200),
    )?;
    let runtime = current_thread_runtime()?;
    let reply = runtime.block_on(http.send_stream(&wire()))?;
    assert_eq!(reply.status, 200);
    let mut body = reply.body;
    let first = runtime
        .block_on(body.next())
        .ok_or("missing first chunk")??;
    assert_eq!(&first[..], b"hello");
    let second = runtime
        .block_on(body.next())
        .ok_or("stalled stream ended without a timeout failure")?;
    match second {
        Err(error) => {
            let message = error.to_string();
            if !message.contains("timed out") {
                return Err(format!("stall failure is not a timeout: {message}").into());
            }
        }
        Ok(bytes) => {
            return Err(format!("stalled stream yielded {bytes:?} after the gap deadline").into());
        }
    }
    peer.join().map_err(|_| "peer thread panicked")??;
    Ok(())
}

#[test]
fn consumer_drop_cancels_the_upstream_connection() -> TestResult {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let base_url = format!("http://{}", listener.local_addr()?);
    let peer = thread::spawn(move || drop_cancellation_peer(listener));
    let http = RigHttp::new(base_url)?;
    let runtime = current_thread_runtime()?;
    let reply = runtime.block_on(http.send_stream(&wire()))?;
    assert_eq!(reply.status, 200);
    let mut body = reply.body;
    let first = runtime
        .block_on(body.next())
        .ok_or("missing first chunk")??;
    assert_eq!(&first[..], b"hello");
    drop(body);
    let aborted = runtime
        .block_on(async { tokio::task::spawn_blocking(move || peer.join()).await })?
        .map_err(|_| "peer thread panicked")??;
    if !aborted {
        return Err("consumer drop did not cancel the upstream connection".into());
    }
    Ok(())
}

#[test]
fn raw_declared_oversize_rejected_before_body_read() -> TestResult {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let base_url = format!("http://{}", listener.local_addr()?);
    let peer = thread::spawn(move || declared_oversize_peer(listener));
    let http = RigHttp::with_timeouts(
        base_url,
        Duration::from_secs(2),
        Duration::from_secs(2),
        Duration::from_millis(500),
    )?;
    let result = current_thread_runtime()?.block_on(http.send_raw(&wire()));
    match result {
        Err(error) => {
            let message = error.to_string();
            if message.contains("timed out") {
                return Err(
                    format!("declared oversize was mistaken for a stall: {message}").into(),
                );
            }
            assert_exceeds(&error, MAX_BODY_BYTES)?;
        }
        Ok(reply) => {
            return Err(format!("oversize raw body accepted: {} bytes", reply.body.len()).into());
        }
    }
    peer.join().map_err(|_| "peer thread panicked")??;
    Ok(())
}

#[test]
fn raw_chunked_oversize_rejected_mid_read() -> TestResult {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let base_url = format!("http://{}", listener.local_addr()?);
    let chunk = vec![b'x'; CHUNK_BYTES];
    let peer_chunks = vec![chunk; 5];
    let peer = thread::spawn(move || streaming_peer(listener, peer_chunks, true));
    let http = RigHttp::new(base_url)?;
    let result = current_thread_runtime()?.block_on(http.send_raw(&wire()));
    match result {
        Err(error) => assert_exceeds(&error, MAX_BODY_BYTES)?,
        Ok(reply) => {
            return Err(format!("oversize raw body accepted: {} bytes", reply.body.len()).into());
        }
    }
    peer.join().map_err(|_| "peer thread panicked")??;
    Ok(())
}

#[test]
fn raw_stall_times_out_on_body_deadline() -> TestResult {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let base_url = format!("http://{}", listener.local_addr()?);
    let peer = thread::spawn(move || stalled_stream_peer(listener));
    let http = RigHttp::with_timeouts(
        base_url,
        Duration::from_secs(2),
        Duration::from_secs(2),
        Duration::from_millis(300),
    )?;
    let result = current_thread_runtime()?.block_on(http.send_raw(&wire()));
    match result {
        Err(error) => {
            let message = error.to_string();
            if !message.contains("timed out") {
                return Err(format!("stall failure is not a timeout: {message}").into());
            }
        }
        Ok(_) => return Err("stalled raw body became success".into()),
    }
    peer.join().map_err(|_| "peer thread panicked")??;
    Ok(())
}

#[test]
fn raw_success_receipt_preserves_status_headers_and_body() -> TestResult {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let base_url = format!("http://{}", listener.local_addr()?);
    let payload = br#"{"status":"completed","output":[]}"#.to_vec();
    let peer_payload = payload.clone();
    let peer = thread::spawn(move || {
        status_reply_peer(
            listener,
            "201 Created",
            "application/json",
            peer_payload,
            false,
        )
    });
    let http = RigHttp::new(base_url)?;
    let reply = current_thread_runtime()?.block_on(http.send_raw(&wire()))?;
    assert_eq!(reply.status, 201);
    assert_eq!(reply.body, Bytes::from(payload));
    assert_eq!(
        reply
            .headers
            .get("content-type")
            .and_then(|value| value.to_str().ok()),
        Some("application/json")
    );
    peer.join().map_err(|_| "peer thread panicked")??;
    Ok(())
}

#[test]
fn async_provider_parses_the_bounded_raw_body() -> TestResult {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let base_url = format!("http://{}", listener.local_addr()?);
    let payload = br#"{"status":"completed","output":[]}"#.to_vec();
    let peer_payload = payload.clone();
    let peer = thread::spawn(move || {
        status_reply_peer(listener, "200 OK", "application/json", peer_payload, false)
    });
    let http = RigHttp::new(base_url)?;
    let reply = current_thread_runtime()?.block_on(AsyncProvider::send(&http, &wire()))?;
    assert_eq!(reply.status, 200);
    assert_eq!(reply.body, json!({"status": "completed", "output": []}));
    assert_eq!(reply.raw, r#"{"status":"completed","output":[]}"#);
    peer.join().map_err(|_| "peer thread panicked")??;
    Ok(())
}

#[test]
fn credential_bearing_base_url_is_redacted_in_errors() -> TestResult {
    let http = RigHttp::new("http://lewis:sup3rs3cret@127.0.0.1:9")?;
    let error = current_thread_runtime()?
        .block_on(http.send_raw(&wire()))
        .err()
        .ok_or("connect to the discard port unexpectedly succeeded")?;
    let message = error.to_string();
    if message.contains("sup3rs3cret") {
        return Err(format!("credential leaked into the error: {message}").into());
    }
    if !message.contains("127.0.0.1:9") {
        return Err(format!("redaction dropped the host: {message}").into());
    }
    Ok(())
}

#[test]
fn bounded_stream_boundary_passes_and_oversize_terminates() -> TestResult {
    let inner: BodyStream = Box::pin(futures_util::stream::iter(vec![
        Ok(Bytes::from_static(b"1234")),
        Ok(Bytes::from_static(b"5678")),
        Ok(Bytes::from_static(b"x")),
    ]));
    let mut received = Vec::new();
    current_thread_runtime()?.block_on(async {
        let mut stream = BoundedStream::new(inner, 8, Duration::from_secs(5));
        while let Some(item) = stream.next().await {
            received.push(item);
        }
        Ok::<(), Box<dyn Error>>(())
    })?;
    assert_eq!(
        received.len(),
        3,
        "boundary must pass, then oversize, then a clean end"
    );
    match &received[0] {
        Ok(bytes) => assert_eq!(&bytes[..], b"1234"),
        Err(error) => return Err(error.to_string().into()),
    }
    match &received[1] {
        Ok(bytes) => assert_eq!(&bytes[..], b"5678"),
        Err(error) => return Err(error.to_string().into()),
    }
    match &received[2] {
        Err(error) => assert_exceeds(error, 8)?,
        Ok(bytes) => return Err(format!("oversize chunk yielded as success: {bytes:?}").into()),
    }
    Ok(())
}

#[test]
fn bounded_stream_passes_through_inner_error_and_closes() -> TestResult {
    let inner: BodyStream = Box::pin(futures_util::stream::iter(vec![
        Ok(Bytes::from_static(b"ab")),
        Err(FactoryError::new("upstream boom")),
        Ok(Bytes::from_static(b"never")),
    ]));
    let mut received = Vec::new();
    current_thread_runtime()?.block_on(async {
        let mut stream = BoundedStream::new(inner, 64, Duration::from_secs(5));
        while let Some(item) = stream.next().await {
            received.push(item);
        }
        Ok::<(), Box<dyn Error>>(())
    })?;
    assert_eq!(received.len(), 2);
    match &received[0] {
        Ok(bytes) => assert_eq!(&bytes[..], b"ab"),
        Err(error) => return Err(error.to_string().into()),
    }
    match &received[1] {
        Err(error) => assert_eq!(error.to_string(), "upstream boom"),
        Ok(bytes) => return Err(format!("inner error was replaced by: {bytes:?}").into()),
    }
    Ok(())
}

#[test]
fn raw_header_wait_is_not_capped_by_the_body_deadline() -> TestResult {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let base_url = format!("http://{}", listener.local_addr()?);
    let payload = br#"{"status":"completed"}"#.to_vec();
    let peer = thread::spawn(move || delayed_headers_peer(listener, payload));
    let http = RigHttp::with_stage_timeouts(
        base_url,
        Duration::from_secs(2),
        Duration::from_millis(150),
        Duration::from_secs(5),
        Duration::from_millis(200),
    )?;
    let reply = current_thread_runtime()?.block_on(http.send_raw(&wire()))?;
    assert_eq!(reply.status, 200);
    assert_eq!(&reply.body[..], br#"{"status":"completed"}"#);
    peer.join().map_err(|_| "peer thread panicked")??;
    Ok(())
}

#[test]
fn stream_header_wait_uses_the_short_stream_deadline() -> TestResult {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let base_url = format!("http://{}", listener.local_addr()?);
    let peer = thread::spawn(move || delayed_headers_peer(listener, b"{}".to_vec()));
    let http = RigHttp::with_stage_timeouts(
        base_url,
        Duration::from_secs(2),
        Duration::from_millis(150),
        Duration::from_secs(5),
        Duration::from_secs(5),
    )?;
    match current_thread_runtime()?.block_on(http.send_stream(&wire())) {
        Err(error) => assert_eq!(error.to_string(), "rig http response headers timed out"),
        Ok(_) => return Err("stream headers outlived the stream deadline".into()),
    }
    peer.join().map_err(|_| "peer thread panicked")??;
    Ok(())
}

#[test]
fn raw_header_wait_fails_explicitly_at_the_buffered_deadline() -> TestResult {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let base_url = format!("http://{}", listener.local_addr()?);
    let peer = thread::spawn(move || delayed_headers_peer(listener, b"{}".to_vec()));
    let http = RigHttp::with_timeouts(
        base_url,
        Duration::from_secs(2),
        Duration::from_millis(150),
        Duration::from_secs(5),
    )?;
    match current_thread_runtime()?.block_on(http.send_raw(&wire())) {
        Err(error) => assert_eq!(error.to_string(), "rig http response headers timed out"),
        Ok(_) => return Err("raw headers outlived the configured deadline".into()),
    }
    peer.join().map_err(|_| "peer thread panicked")??;
    Ok(())
}

fn delayed_headers_peer(listener: TcpListener, payload: Vec<u8>) -> std::io::Result<()> {
    let (stream, _) = listener.accept()?;
    let mut reader = BufReader::new(stream);
    read_request(&mut reader)?;
    let mut stream = reader.into_inner();
    thread::sleep(Duration::from_millis(600));
    let sent = write!(
        stream,
        "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
        payload.len()
    )
    .and_then(|()| stream.write_all(&payload))
    .and_then(|()| stream.flush());
    match sent {
        Err(error) if is_client_abort(&error) => Ok(()),
        other => other,
    }
}

fn streaming_peer(
    listener: TcpListener,
    chunks: Vec<Vec<u8>>,
    tolerate_abort: bool,
) -> std::io::Result<()> {
    let (stream, _) = listener.accept()?;
    let mut reader = BufReader::new(stream);
    read_request(&mut reader)?;
    let mut stream = reader.into_inner();
    // A peer whose client stopped reading must fail, not hang the test.
    stream.set_write_timeout(Some(Duration::from_secs(10)))?;
    stream.write_all(
        b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\n\
          transfer-encoding: chunked\r\nconnection: close\r\n\r\n",
    )?;
    for chunk in &chunks {
        stream.write_all(format!("{:X}\r\n", chunk.len()).as_bytes())?;
        match stream
            .write_all(chunk)
            .and_then(|()| stream.write_all(b"\r\n"))
        {
            Ok(()) => {}
            Err(error) if tolerate_abort && is_client_abort(&error) => return Ok(()),
            Err(error) => return Err(error),
        }
    }
    stream.write_all(b"0\r\n\r\n")?;
    stream.flush()
}

fn declared_oversize_peer(listener: TcpListener) -> std::io::Result<()> {
    let (stream, _) = listener.accept()?;
    let mut reader = BufReader::new(stream);
    read_request(&mut reader)?;
    let mut stream = reader.into_inner();
    stream.write_all(
        format!(
            "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {DECLARED_OVERSIZE}\r\nconnection: close\r\n\r\n"
        )
        .as_bytes(),
    )?;
    stream.flush()?;
    thread::sleep(Duration::from_secs(2));
    Ok(())
}

fn stalled_stream_peer(listener: TcpListener) -> std::io::Result<()> {
    let (stream, _) = listener.accept()?;
    let mut reader = BufReader::new(stream);
    read_request(&mut reader)?;
    let mut stream = reader.into_inner();
    stream.write_all(
        b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\n\
          transfer-encoding: chunked\r\nconnection: close\r\n\r\n",
    )?;
    stream.write_all(b"5\r\nhello\r\n")?;
    stream.flush()?;
    thread::sleep(Duration::from_secs(2));
    match stream.write_all(b"5\r\nworld\r\n0\r\n\r\n") {
        Ok(()) => stream.flush(),
        Err(error) if is_client_abort(&error) => Ok(()),
        Err(error) => Err(error),
    }
}

fn drop_cancellation_peer(listener: TcpListener) -> std::io::Result<bool> {
    let (stream, _) = listener.accept()?;
    let mut reader = BufReader::new(stream);
    read_request(&mut reader)?;
    let mut stream = reader.into_inner();
    stream.write_all(
        b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\n\
          transfer-encoding: chunked\r\nconnection: close\r\n\r\n",
    )?;
    stream.write_all(b"5\r\nhello\r\n")?;
    stream.flush()?;
    stream.set_read_timeout(Some(Duration::from_secs(2)))?;
    match std::io::Read::read(&mut stream, &mut [0; 1]) {
        Ok(n) => Ok(n == 0),
        Err(error) if is_client_abort(&error) => Ok(true),
        Err(error) => Err(error),
    }
}

fn status_reply_peer(
    listener: TcpListener,
    status: &str,
    content_type: &str,
    payload: Vec<u8>,
    tolerate_client_abort: bool,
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
    match stream.write_all(&payload) {
        Ok(()) => stream.flush(),
        Err(error) if tolerate_client_abort && is_client_abort(&error) => Ok(()),
        Err(error) => Err(error),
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

fn is_client_abort(error: &std::io::Error) -> bool {
    matches!(
        error.kind(),
        std::io::ErrorKind::ConnectionReset
            | std::io::ErrorKind::BrokenPipe
            | std::io::ErrorKind::UnexpectedEof
    )
}
