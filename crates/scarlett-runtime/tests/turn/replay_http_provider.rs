use std::error::Error;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::thread;

use scarlett_runtime::turn::controller_chat::{CancelFlag, ChatProvider, ChatReply};
use scarlett_runtime::turn::http_provider::HttpChatProvider;
use serde_json::{Value, json};

type TestResult = Result<(), Box<dyn Error>>;



const API_KEY: &str = "test-key";
const SSE_EVENT_LIMIT: usize = 4 * 1024 * 1024;

fn idle() -> CancelFlag {
    Arc::new(AtomicBool::new(false))
}

fn expected_request(body: Value) -> Seen {
    Seen {
        path: "/v1/chat/completions".to_owned(),
        authorization: format!("Bearer {API_KEY}"),
        body,
    }
}

#[derive(Debug, PartialEq)]
struct Seen {
    path: String,
    authorization: String,
    body: Value,
}

struct Reply {
    status_line: &'static str,
    content_type: &'static str,
    extra_headers: &'static str,
    payload: String,
}

impl Reply {
    fn new(status_line: &'static str, content_type: &'static str, payload: String) -> Self {
        Self {
            status_line,
            content_type,
            extra_headers: "",
            payload,
        }
    }
}

fn serve_script(
    listener: TcpListener,
    replies: Vec<Reply>,
) -> thread::JoinHandle<Result<Vec<Seen>, std::io::Error>> {
    thread::spawn(move || {
        let mut seen = Vec::new();
        for reply in replies {
            let (stream, _) = listener.accept()?;
            seen.push(answer(stream, &reply)?);
        }
        Ok(seen)
    })
}

fn answer(stream: std::net::TcpStream, reply: &Reply) -> Result<Seen, std::io::Error> {
    let mut reader = BufReader::new(stream);
    let mut path = String::new();
    let mut authorization = String::new();
    let mut length = 0_usize;
    let mut first = true;
    loop {
        let mut line = String::new();
        reader.read_line(&mut line)?;
        let trimmed = line.trim_end();
        if trimmed.is_empty() {
            break;
        }
        if first {
            path = trimmed.split(' ').nth(1).unwrap_or_default().to_owned();
            first = false;
        } else if let Some((name, value)) = trimmed.split_once(':') {
            match name.to_ascii_lowercase().as_str() {
                "authorization" => authorization = value.trim().to_owned(),
                "content-length" => length = value.trim().parse().unwrap_or(0),
                _ => {}
            }
        }
    }
    let mut raw = vec![0_u8; length];
    reader.read_exact(&mut raw)?;
    let body = serde_json::from_slice(&raw).map_err(std::io::Error::other)?;
    let mut stream = reader.into_inner();
    write!(
        stream,
        "{}\r\ncontent-type: {}\r\n{}content-length: {}\r\nconnection: close\r\n\r\n{}",
        reply.status_line,
        reply.content_type,
        reply.extra_headers,
        reply.payload.len(),
        reply.payload
    )?;
    Ok(Seen {
        path,
        authorization,
        body,
    })
}

fn serve_once(
    listener: TcpListener,
    status_line: &'static str,
    content_type: &'static str,
    payload: String,
) -> thread::JoinHandle<Result<Vec<Seen>, std::io::Error>> {
    serve_script(
        listener,
        vec![Reply::new(status_line, content_type, payload)],
    )
}

fn sse_payload(chunks: &[Value]) -> String {
    let mut out = String::new();
    for chunk in chunks {
        out.push_str(&format!("data: {chunk}\n\n"));
    }
    out.push_str("data: [DONE]\n\n");
    out
}





#[test]
fn joins_multi_line_data_into_one_event() -> TestResult {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let base = format!("http://{}/v1", listener.local_addr()?);
    let payload = "data: {\"id\":\"a\",\ndata: \"x\":1}\n\ndata: [DONE]\n\n".to_owned();
    let server = serve_once(listener, "HTTP/1.1 200 OK", "text/event-stream", payload);

    let provider = HttpChatProvider::new(&base, API_KEY)?;
    let reply = provider
        .stream(&json!({"model": "m"}), &idle())
        .map_err(|e| format!("{e:?}"))?;
    let ChatReply::Stream(iter) = reply else {
        return Err("expected a stream reply".into());
    };
    let received = iter
        .collect::<Result<Vec<Value>, _>>()
        .map_err(|e| format!("{e:?}"))?;
    server.join().map_err(|_| "stub thread panicked")??;
    assert_eq!(received, vec![json!({"id": "a", "x": 1})]);
    Ok(())
}





fn captured_reply(request: &Value) -> Result<Reply, Box<dyn Error>> {
    let status = request["status"]
        .as_u64()
        .ok_or("captured status missing")?;
    if status == 200 {
        let chunks = request["chunks"]
            .as_array()
            .ok_or("captured stream has no chunks")?;
        return Ok(Reply::new(
            "HTTP/1.1 200 OK",
            "text/event-stream",
            sse_payload(chunks),
        ));
    }
    let body = request["body_text"]
        .as_str()
        .ok_or("captured body missing")?
        .to_owned();
    Ok(Reply {
        status_line: "HTTP/1.1 503 Service Unavailable",
        content_type: "application/json",
        extra_headers: "retry-after: 0\r\n",
        payload: body,
    })
}





fn serve_stalled(
    listener: TcpListener,
    release: std::sync::mpsc::Receiver<()>,
) -> thread::JoinHandle<()> {
    thread::spawn(move || {
        let Ok((stream, _)) = listener.accept() else {
            return;
        };
        let mut reader = BufReader::new(stream);
        let mut line = String::new();
        while reader.read_line(&mut line).is_ok_and(|n| n > 0) {
            if line.trim_end().is_empty() {
                break;
            }
            line.clear();
        }
        let mut stream = reader.into_inner();
        let head =
            "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\n";
        let _ = stream.write_all(format!("{head}data: {{\"id\":\"a\"}}\n\n").as_bytes());
        let _ = stream.flush();
        let _ = release.recv();
    })
}

#[test]
fn cancel_ends_a_stream_blocked_on_the_network() -> TestResult {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let base = format!("http://{}/v1", listener.local_addr()?);
    let (release, held) = std::sync::mpsc::channel();
    let server = serve_stalled(listener, held);

    let provider = HttpChatProvider::new(&base, API_KEY)?;
    let cancel = idle();
    let ChatReply::Stream(mut chunks) = provider
        .stream(&json!({"model": "m"}), &cancel)
        .map_err(|e| format!("{e:?}"))?
    else {
        return Err("expected a stream reply".into());
    };
    let first = chunks
        .next()
        .ok_or("no first chunk")?
        .map_err(|e| format!("{e:?}"))?;
    assert_eq!(first, json!({"id": "a"}));
    cancel.store(true, std::sync::atomic::Ordering::Relaxed);
    let started = std::time::Instant::now();
    let after = chunks.next();
    let waited = started.elapsed();
    drop(release);
    server.join().map_err(|_| "stub thread panicked")?;
    assert!(
        after.is_none(),
        "a cancelled stream yields no further chunk"
    );
    assert!(
        waited < std::time::Duration::from_secs(1),
        "cancel waited {waited:?}"
    );
    Ok(())
}
#[test]
fn sse_event_limit_accepts_max_and_rejects_max_plus_one() -> TestResult {
    for (size, is_over) in [(SSE_EVENT_LIMIT, false), (SSE_EVENT_LIMIT + 1, true)] {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let base = format!("http://{}/v1", listener.local_addr()?);
        let server = serve_once(
            listener,
            "HTTP/1.1 200 OK",
            "text/event-stream",
            whitespace_event(size),
        );
        let provider = HttpChatProvider::new(&base, API_KEY)?;
        let reply = provider
            .stream(&json!({"model": "m"}), &idle())
            .map_err(|error| format!("{error:?}"))?;
        let ChatReply::Stream(mut chunks) = reply else {
            return Err("expected a stream reply".into());
        };
        let first = chunks.next().ok_or("SSE event was not returned")?;
        if is_over {
            let error = first.err().ok_or("oversized SSE event was accepted")?;
            assert!(error.to_string().contains("SSE event exceeds"));
        } else {
            assert_eq!(first?, json!({}));
        }
        let server_result = server.join().map_err(|_| "stub thread panicked")?;
        match server_result {
            Ok(_) => {}
            Err(error)
                if is_over
                    && matches!(
                        error.kind(),
                        std::io::ErrorKind::BrokenPipe | std::io::ErrorKind::ConnectionReset
                    ) => {}
            Err(error) => return Err(error.into()),
        }
    }
    Ok(())
}

#[test]
fn cancellation_before_response_headers_returns_an_empty_stream() -> TestResult {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let base = format!("http://{}/v1", listener.local_addr()?);
    let (request_seen, request_seen_rx) = std::sync::mpsc::sync_channel(1);
    let server = thread::spawn(move || hold_until_client_closes(listener, request_seen));
    let cancel = idle();
    let cancel_for_thread = Arc::clone(&cancel);
    let cancellation = thread::spawn(move || -> std::io::Result<()> {
        request_seen_rx
            .recv_timeout(std::time::Duration::from_secs(2))
            .map_err(std::io::Error::other)?;
        cancel_for_thread.store(true, std::sync::atomic::Ordering::Relaxed);
        Ok(())
    });
    let provider = HttpChatProvider::new(&base, API_KEY)?;
    let reply = provider
        .stream(&json!({"model": "m"}), &cancel)
        .map_err(|error| format!("{error:?}"))?;
    let ChatReply::Stream(mut chunks) = reply else {
        return Err("cancelled pre-header request did not return a stream".into());
    };
    assert!(chunks.next().is_none());
    cancellation
        .join()
        .map_err(|_| "cancellation thread panicked")??;
    server.join().map_err(|_| "stub thread panicked")??;
    Ok(())
}

fn whitespace_event(size: usize) -> String {
    let opening = "data: {\n";
    let closing = "data: }\n\n";
    let line_size = 200_007;
    let mut event = String::with_capacity(size);
    event.push_str(opening);
    let mut remaining = size - opening.len() - closing.len();
    while remaining > 0 {
        let padding_line_size = if remaining >= line_size && remaining - line_size >= 7 {
            line_size
        } else {
            remaining
        };
        if padding_line_size < 7 {
            return String::new();
        }
        event.push_str("data: ");
        event.extend(std::iter::repeat_n(' ', padding_line_size - 7));
        event.push('\n');
        remaining -= padding_line_size;
    }
    event.push_str(closing);
    event
}

fn hold_until_client_closes(
    listener: TcpListener,
    request_seen: std::sync::mpsc::SyncSender<()>,
) -> std::io::Result<()> {
    let (stream, _) = listener.accept()?;
    let mut reader = BufReader::new(stream);
    drain_request(&mut reader)?;
    request_seen.send(()).map_err(std::io::Error::other)?;
    let mut stream = reader.into_inner();
    stream.set_read_timeout(Some(std::time::Duration::from_secs(2)))?;
    let mut byte = [0_u8; 1];
    match stream.read(&mut byte) {
        Ok(0) => Ok(()),
        Ok(_) => Err(std::io::Error::other("client wrote after request body")),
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

fn drain_request(reader: &mut BufReader<TcpStream>) -> std::io::Result<()> {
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
