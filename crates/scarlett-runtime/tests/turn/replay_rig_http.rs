use std::collections::BTreeMap;
use std::error::Error;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::thread;

use scarlett_runtime::providers::RigChatProvider;
use scarlett_runtime::turn::controller_chat::{ChatProvider, ChatReply};
use scarlett_runtime::turn::provider::{Provider, WireRequest};
use scarlett_runtime::turn::rig_http::RigProvider;
use serde_json::{Value, json};

type TestResult = Result<(), Box<dyn Error>>;

struct Received {
    head: String,
    body: Vec<u8>,
}

type Server = thread::JoinHandle<Result<Received, String>>;

fn read_request(stream: TcpStream) -> Result<(Received, TcpStream), String> {
    let mut reader = BufReader::new(stream);
    let mut head = String::new();
    let mut content_length = 0usize;
    loop {
        let mut line = String::new();
        reader.read_line(&mut line).map_err(|e| e.to_string())?;
        if line == "\r\n" || line.is_empty() {
            break;
        }
        if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
            content_length = value.trim().parse().map_err(|_| "bad content-length")?;
        }
        head.push_str(&line);
    }
    let mut body = vec![0u8; content_length];
    reader.read_exact(&mut body).map_err(|e| e.to_string())?;
    Ok((Received { head, body }, reader.into_inner()))
}

fn write_reply(
    mut stream: TcpStream,
    status: &str,
    extra_headers: &str,
    body: &str,
) -> Result<(), String> {
    write!(
        stream,
        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n{extra_headers}\r\n{body}",
        body.len()
    )
    .map_err(|e| e.to_string())
}

fn serve_once(
    status: &'static str,
    extra_headers: &'static str,
    body: String,
) -> Result<(String, Server), Box<dyn Error>> {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let base = format!("http://{}", listener.local_addr()?);
    let handle = thread::spawn(move || -> Result<Received, String> {
        let (stream, _) = listener.accept().map_err(|e| e.to_string())?;
        let (received, stream) = read_request(stream)?;
        write_reply(stream, status, extra_headers, &body)?;
        Ok(received)
    });
    Ok((base, handle))
}

fn header_map(headers: &Value) -> Result<BTreeMap<String, String>, Box<dyn Error>> {
    let mut map = BTreeMap::new();
    for (name, value) in headers.as_object().ok_or("headers is not an object")? {
        map.insert(
            name.clone(),
            value
                .as_str()
                .ok_or("header value is not a string")?
                .to_owned(),
        );
    }
    Ok(map)
}

#[test]
fn error_status_comes_back_as_the_reply() -> TestResult {
    let error_body = json!({"type": "error", "error": {"type": "overloaded_error"}});
    let (base, server) = serve_once("500 Internal Server Error", "", error_body.to_string())?;
    let provider = RigProvider::new(base)?;
    let reply = provider.send(&WireRequest {
        path: "/v1/messages".to_owned(),
        headers: BTreeMap::new(),
        body: json!({"model": "m"}),
    })?;
    server.join().map_err(|_| "stub panicked")??;
    assert_eq!(reply.status, 500);
    assert_eq!(reply.body, error_body);
    Ok(())
}

/// A provider that answers with a redirect to `target`, another origin.
fn redirecting_to(target: &TcpListener) -> Result<(String, Server), Box<dyn Error>> {
    target.set_nonblocking(true)?;
    let location = format!("Location: http://{}/leak\r\n", target.local_addr()?);
    serve_once("307 Temporary Redirect", location.leak(), "{}".to_owned())
}

fn assert_untouched(target: &TcpListener) {
    let reached = target.accept().map(|_| ()).map_err(|error| error.kind());
    assert_eq!(reached, Err(std::io::ErrorKind::WouldBlock));
}

#[test]
fn redirect_to_another_origin_never_gets_the_key() -> TestResult {
    let target = TcpListener::bind("127.0.0.1:0")?;
    let (base, server) = redirecting_to(&target)?;
    let reply = RigProvider::new(base)?.send(&WireRequest {
        path: "/v1/messages".to_owned(),
        headers: BTreeMap::from([("x-api-key".to_owned(), "secret".to_owned())]),
        body: json!({"model": "m"}),
    })?;
    let received = server.join().map_err(|_| "stub panicked")??;
    assert!(received.head.contains("x-api-key: secret"));
    assert_eq!(reply.status, 307);
    assert_untouched(&target);
    Ok(())
}

#[test]
fn chat_redirect_to_another_origin_fails_without_a_second_request() -> TestResult {
    let target = TcpListener::bind("127.0.0.1:0")?;
    let (base, server) = redirecting_to(&target)?;
    let reply = RigChatProvider::new(&format!("{base}/v1"), "secret")?.stream(
        &json!({"model": "m", "messages": [{"role": "user", "content": "hi"}], "stream": true}),
        &std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
    );
    let failed = match reply {
        Err(_) => true,
        Ok(ChatReply::Status { status, .. }) => status == 307,
        Ok(ChatReply::Stream(chunks)) => chunks.collect::<Result<Vec<_>, _>>().is_err(),
    };
    server.join().map_err(|_| "stub panicked")??;
    assert!(failed);
    assert_untouched(&target);
    Ok(())
}

#[test]
fn redirect_is_followed_as_fetch_does() -> TestResult {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let base = format!("http://{}", listener.local_addr()?);
    let answer = json!({"moved": true}).to_string();
    let server = thread::spawn(move || -> Result<(Received, Received), String> {
        let (first, _) = listener.accept().map_err(|e| e.to_string())?;
        let (redirected, stream) = read_request(first)?;
        write_reply(
            stream,
            "307 Temporary Redirect",
            "Location: /moved\r\n",
            "{}",
        )?;
        let (second, _) = listener.accept().map_err(|e| e.to_string())?;
        let (moved, stream) = read_request(second)?;
        write_reply(stream, "200 OK", "", &answer)?;
        Ok((redirected, moved))
    });
    let provider = RigProvider::new(base)?;
    let reply = provider.send(&WireRequest {
        path: "/v1/messages".to_owned(),
        headers: BTreeMap::new(),
        body: json!({"model": "m"}),
    })?;
    let (redirected, moved) = server.join().map_err(|_| "stub panicked")??;
    assert!(redirected.head.starts_with("POST /v1/messages "));
    assert!(moved.head.starts_with("POST /moved "));
    assert_eq!(moved.body, redirected.body);
    assert_eq!(reply.status, 200);
    assert_eq!(reply.body, json!({"moved": true}));
    Ok(())
}
