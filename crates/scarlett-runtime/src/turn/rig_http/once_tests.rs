use std::error::Error;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::thread;
use std::time::{Duration, Instant};

use bytes::Bytes;
use http::HeaderMap;
use serde_json::json;

use super::{MAX_ONCE_BODY_BYTES, OnceError, ResponsesOnce};

type TestResult = Result<(), Box<dyn Error>>;

const CHUNK_BYTES: usize = 1024 * 1024;

#[test]
fn redirect_307_never_emits_a_second_post() -> TestResult {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let base_url = format!("http://{}", listener.local_addr()?);
    let peer = thread::spawn(move || redirect_once_peer(listener));
    let once = ResponsesOnce::new(&base_url)?;
    let response = current_thread_runtime()?
        .block_on(once.send(HeaderMap::new(), Bytes::from_static(b"{}")))?;
    assert_eq!(response.status, 307);
    assert_eq!(
        response
            .headers
            .get("location")
            .and_then(|value| value.to_str().ok()),
        Some("/v1/responses")
    );
    assert!(response.body.is_empty());
    let saw_second = peer.join().map_err(|_| "peer thread panicked")??;
    if saw_second {
        return Err("307 triggered a second POST".into());
    }
    Ok(())
}

#[test]
fn oversize_declared_length_is_rejected_before_reading() -> TestResult {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let base_url = format!("http://{}", listener.local_addr()?);
    let payload = vec![b'x'; MAX_ONCE_BODY_BYTES + 1];
    let peer = thread::spawn(move || {
        status_reply_peer(listener, "200 OK", "application/json", payload, true)
    });
    let once = ResponsesOnce::new(&base_url)?;
    let result =
        current_thread_runtime()?.block_on(once.send(HeaderMap::new(), Bytes::from_static(b"{}")));
    match result {
        Err(OnceError::Oversize { limit_bytes }) => assert_eq!(limit_bytes, MAX_ONCE_BODY_BYTES),
        Err(error) => return Err(format!("{error:?}").into()),
        Ok(_) => return Err("oversize terminal payload was accepted".into()),
    }
    peer.join().map_err(|_| "peer thread panicked")??;
    Ok(())
}

#[test]
fn oversize_chunked_body_is_rejected_mid_read() -> TestResult {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let base_url = format!("http://{}", listener.local_addr()?);
    let peer = thread::spawn(move || chunked_oversize_peer(listener));
    let once = ResponsesOnce::new(&base_url)?;
    let result =
        current_thread_runtime()?.block_on(once.send(HeaderMap::new(), Bytes::from_static(b"{}")));
    let rejected_oversize = matches!(
        &result,
        Err(OnceError::Oversize { limit_bytes }) if *limit_bytes == MAX_ONCE_BODY_BYTES
    );
    let peer_aborted = peer.join().map_err(|_| "peer thread panicked")??;
    if peer_aborted && !rejected_oversize {
        return Err(
            "chunked response peer observed a client abort without an oversize rejection".into(),
        );
    }
    match result {
        Err(OnceError::Oversize { limit_bytes }) => assert_eq!(limit_bytes, MAX_ONCE_BODY_BYTES),
        Err(error) => return Err(format!("{error:?}").into()),
        Ok(_) => return Err("oversize chunked terminal payload was accepted".into()),
    }
    Ok(())
}

#[test]
fn body_at_limit_is_preserved_as_success() -> TestResult {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let base_url = format!("http://{}", listener.local_addr()?);
    let payload = vec![b'x'; MAX_ONCE_BODY_BYTES];
    let peer_payload = payload.clone();
    let peer = thread::spawn(move || {
        status_reply_peer(listener, "200 OK", "application/json", peer_payload, false)
    });
    let once = ResponsesOnce::new(&base_url)?;
    let response = current_thread_runtime()?
        .block_on(once.send(HeaderMap::new(), Bytes::from_static(b"{}")))?;
    assert_eq!(response.status, 200);
    assert_eq!(response.body, Bytes::from(payload));
    peer.join().map_err(|_| "peer thread panicked")??;
    Ok(())
}

#[test]
fn truncated_terminal_payload_never_becomes_success() -> TestResult {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let base_url = format!("http://{}", listener.local_addr()?);
    let peer = thread::spawn(move || truncated_peer(listener));
    let once = ResponsesOnce::new(&base_url)?;
    let result =
        current_thread_runtime()?.block_on(once.send(HeaderMap::new(), Bytes::from_static(b"{}")));
    match result {
        Err(OnceError::MalformedPayload(_)) | Err(OnceError::Transport(_)) => {}
        Err(error) => return Err(format!("{error:?}").into()),
        Ok(_) => return Err("truncated terminal payload became success".into()),
    }
    peer.join().map_err(|_| "peer thread panicked")??;
    Ok(())
}

#[test]
fn stalled_terminal_payload_times_out_instead_of_succeeding() -> TestResult {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let base_url = format!("http://{}", listener.local_addr()?);
    let peer = thread::spawn(move || stalled_headers_peer(listener));
    let once = ResponsesOnce::with_timeouts(
        &base_url,
        Duration::from_secs(2),
        Duration::from_secs(2),
        Duration::from_millis(200),
    )?;
    let result =
        current_thread_runtime()?.block_on(once.send(HeaderMap::new(), Bytes::from_static(b"{}")));
    match result {
        Err(OnceError::Timeout("response body")) => {}
        Err(error) => return Err(format!("{error:?}").into()),
        Ok(_) => return Err("stalled terminal payload became success".into()),
    }
    peer.join().map_err(|_| "peer thread panicked")??;
    Ok(())
}

#[test]
fn headers_arriving_after_body_timeout_still_succeed() -> TestResult {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let base_url = format!("http://{}", listener.local_addr()?);
    let payload = br#"{"status":"completed","output":[]}"#.to_vec();
    let peer_payload = payload.clone();
    let peer = thread::spawn(move || {
        delayed_headers_peer(listener, Duration::from_millis(700), peer_payload)
    });
    // The body deadline is shorter than the peer's header delay: only the
    // headers allowance may govern here, a reqwest read_timeout equal to
    // the body deadline would cut the header wait off early.
    let once = ResponsesOnce::with_timeouts(
        &base_url,
        Duration::from_secs(2),
        Duration::from_secs(4),
        Duration::from_millis(200),
    )?;
    let response = current_thread_runtime()?
        .block_on(once.send_json("test-key", &json!({"model": "test"})))?;
    assert_eq!(response.status, 200);
    assert_eq!(response.body, Bytes::from(payload));
    peer.join().map_err(|_| "peer thread panicked")??;
    Ok(())
}

#[test]
fn success_receipt_preserves_status_headers_and_body() -> TestResult {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let base_url = format!("http://{}", listener.local_addr()?);
    let payload = br#"{"status":"completed","output":[]}"#.to_vec();
    let peer_payload = payload.clone();
    let peer = thread::spawn(move || {
        status_reply_peer(listener, "200 OK", "application/json", peer_payload, false)
    });
    let once = ResponsesOnce::new(&base_url)?;
    let response = current_thread_runtime()?
        .block_on(once.send_json("test-key", &json!({"model": "test"})))?;
    assert_eq!(response.status, 200);
    assert_eq!(response.body, Bytes::from(payload));
    assert_eq!(
        response
            .headers
            .get("content-type")
            .and_then(|value| value.to_str().ok()),
        Some("application/json")
    );
    peer.join().map_err(|_| "peer thread panicked")??;
    Ok(())
}

#[test]
fn terminal_classifier_distinguishes_completed_from_accepted_receipts() -> TestResult {
    use crate::turn::responses_terminal::{Indeterminate, TerminalOutcome};

    for status in ["200 OK", "202 Accepted"] {
        let body = json!({
            "id": "resp_1", "status": "completed",
            "output": [{"type":"message", "role":"assistant",
                "content":[{"type":"output_text","text":"hello"}]}]
        })
        .to_string()
        .into_bytes();
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let once = ResponsesOnce::new(&format!("http://{}", listener.local_addr()?))?;
        let peer = thread::spawn(move || {
            status_reply_peer(listener, status, "application/json", body, false)
        });
        let receipt = current_thread_runtime()?
            .block_on(once.send_json("test-key", &json!({"model":"test","input":"hello"})))?;
        peer.join().map_err(|_| "peer thread panicked")??;
        let outcome = receipt.classify_terminal();
        if status == "200 OK" {
            assert!(matches!(outcome, TerminalOutcome::Completed(done)
                if done.response_id == "resp_1" && done.assembled_text == "hello"));
        } else {
            assert_eq!(
                outcome,
                TerminalOutcome::Indeterminate(Indeterminate::SuccessUnconfirmed { status: 202 })
            );
        }
    }
    Ok(())
}

#[test]
fn malformed_base_url_fails_as_pre_io_build() -> TestResult {
    let error = match ResponsesOnce::new("not a url") {
        Err(error) => error,
        Ok(_) => return Err("malformed base url built a transport".into()),
    };
    match error {
        OnceError::Build(_) => {}
        other => return Err(format!("{other:?}").into()),
    }
    Ok(())
}

#[test]
fn non_http_or_credential_bearing_urls_fail_before_build() {
    for url in [
        "file:///tmp/no",
        "http://secret:password@localhost",
        "http://localhost?token=secret",
        "http://localhost#secret",
    ] {
        assert!(matches!(ResponsesOnce::new(url), Err(OnceError::Build(_))));
    }
}

#[test]
fn invalid_credential_header_fails_as_pre_io_build() -> TestResult {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let base_url = format!("http://{}", listener.local_addr()?);
    let once = ResponsesOnce::new(&base_url)?;
    let result =
        current_thread_runtime()?.block_on(once.send_json("bad\nkey", &json!({"model": "test"})));
    match result {
        Err(OnceError::Build(_)) => {}
        Err(error) => return Err(format!("{error:?}").into()),
        Ok(_) => return Err("invalid credential header reached the network".into()),
    }
    assert_no_second_connection(&listener)?;
    Ok(())
}

fn current_thread_runtime() -> Result<tokio::runtime::Runtime, Box<dyn Error>> {
    Ok(tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?)
}

fn assert_no_second_connection(listener: &TcpListener) -> TestResult {
    listener.set_nonblocking(true)?;
    let deadline = Instant::now() + Duration::from_millis(500);
    loop {
        match listener.accept() {
            Ok((mut stream, _)) => {
                let mut reader = BufReader::new(&mut stream);
                let mut request_line = String::new();
                reader.read_line(&mut request_line)?;
                return Err(format!("unexpected second POST: {request_line}").into());
            }
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                if Instant::now() >= deadline {
                    return Ok(());
                }
                thread::sleep(Duration::from_millis(5));
            }
            Err(error) => return Err(error.into()),
        }
    }
}

fn redirect_once_peer(listener: TcpListener) -> std::io::Result<bool> {
    let (stream, _) = listener.accept()?;
    let mut reader = BufReader::new(stream);
    read_request(&mut reader)?;
    let mut stream = reader.into_inner();
    stream.write_all(
        b"HTTP/1.1 307 Temporary Redirect\r\nlocation: /v1/responses\r\ncontent-length: 0\r\nconnection: close\r\n\r\n",
    )?;
    stream.flush()?;
    listener.set_nonblocking(true)?;
    let deadline = Instant::now() + Duration::from_millis(500);
    loop {
        match listener.accept() {
            Ok((mut stream, _)) => {
                let mut reader = BufReader::new(&mut stream);
                let mut request_line = String::new();
                reader.read_line(&mut request_line)?;
                return Ok(true);
            }
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                if Instant::now() >= deadline {
                    return Ok(false);
                }
                thread::sleep(Duration::from_millis(5));
            }
            Err(error) => return Err(error),
        }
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

fn chunked_oversize_peer(listener: TcpListener) -> std::io::Result<bool> {
    let (stream, _) = listener.accept()?;
    let mut reader = BufReader::new(stream);
    read_request(&mut reader)?;
    let mut stream = reader.into_inner();
    if write_or_client_abort(
        &mut stream,
        b"HTTP/1.1 200 OK\r\ntransfer-encoding: chunked\r\nconnection: close\r\n\r\n",
    )? {
        return Ok(true);
    }
    let chunk = vec![b'x'; CHUNK_BYTES];
    let header = format!("{:X}\r\n", chunk.len());
    for _ in 0..5 {
        if write_or_client_abort(&mut stream, header.as_bytes())?
            || write_or_client_abort(&mut stream, &chunk)?
            || write_or_client_abort(&mut stream, b"\r\n")?
        {
            return Ok(true);
        }
    }
    if write_or_client_abort(&mut stream, b"0\r\n\r\n")? {
        return Ok(true);
    }
    match stream.flush() {
        Ok(()) => Ok(false),
        Err(error) if is_client_abort(&error) => Ok(true),
        Err(error) => Err(error),
    }
}

fn write_or_client_abort(stream: &mut TcpStream, bytes: &[u8]) -> std::io::Result<bool> {
    match stream.write_all(bytes) {
        Ok(()) => Ok(false),
        Err(error) if is_client_abort(&error) => Ok(true),
        Err(error) => Err(error),
    }
}

fn truncated_peer(listener: TcpListener) -> std::io::Result<()> {
    let (stream, _) = listener.accept()?;
    let mut reader = BufReader::new(stream);
    read_request(&mut reader)?;
    let mut stream = reader.into_inner();
    stream.write_all(
        b"HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: 64\r\nconnection: close\r\n\r\n",
    )?;
    stream.write_all(b"{\"status\":\"completed\",\"output\":[")?;
    stream.flush()?;
    Ok(())
}

fn delayed_headers_peer(
    listener: TcpListener,
    delay: Duration,
    payload: Vec<u8>,
) -> std::io::Result<()> {
    let (stream, _) = listener.accept()?;
    let mut reader = BufReader::new(stream);
    read_request(&mut reader)?;
    let mut stream = reader.into_inner();
    thread::sleep(delay);
    write!(
        stream,
        "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
        payload.len()
    )?;
    match stream.write_all(&payload) {
        Ok(()) => stream.flush(),
        Err(error) if is_client_abort(&error) => Ok(()),
        Err(error) => Err(error),
    }
}

fn stalled_headers_peer(listener: TcpListener) -> std::io::Result<()> {
    let (stream, _) = listener.accept()?;
    let mut reader = BufReader::new(stream);
    read_request(&mut reader)?;
    let mut stream = reader.into_inner();
    stream.write_all(
        b"HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: 100\r\nconnection: close\r\n\r\n",
    )?;
    stream.flush()?;
    thread::sleep(Duration::from_millis(800));
    Ok(())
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
