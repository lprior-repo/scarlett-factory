//! Sends the captured Anthropic requests through the production `RigProvider`
//! to a loopback stub, and checks what reached the wire: the path, the body bytes
//! (the compact encoding of the captured body) and every captured header. Also
//! checks that a non-success status is returned as the reply, and that a redirect
//! is not followed.

use std::collections::BTreeMap;
use std::error::Error;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::thread;

use factory_turn::provider::{Provider, WireRequest};
use factory_turn::rig_http::RigProvider;
use serde_json::{Value, json};

type TestResult = Result<(), Box<dyn Error>>;

const FIXTURE: &str = include_str!("fixtures/anthropic_wire.json");

/// What the stub received: the request line plus headers, and the body bytes.
struct Received {
    head: String,
    body: Vec<u8>,
}

type RequestCapture = thread::JoinHandle<Result<Received, String>>;

/// Serves one request on loopback with `status` and `body`, returning what it received.
fn serve_once(
    status: &'static str,
    extra_headers: &'static str,
    body: String,
) -> Result<(String, RequestCapture), Box<dyn Error>> {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let base = format!("http://{}", listener.local_addr()?);
    let handle = thread::spawn(move || -> Result<Received, String> {
        let (stream, _) = listener.accept().map_err(|e| e.to_string())?;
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
        let mut body_bytes = vec![0u8; content_length];
        reader
            .read_exact(&mut body_bytes)
            .map_err(|e| e.to_string())?;
        let mut stream = reader.into_inner();
        write!(
            stream,
            "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n{extra_headers}\r\n{body}",
            body.len()
        )
        .map_err(|e| e.to_string())?;
        Ok(Received {
            head,
            body: body_bytes,
        })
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
fn captured_requests_reach_the_wire_unchanged() -> TestResult {
    let fixture: Value = serde_json::from_str(FIXTURE)?;
    let cases = fixture.as_object().ok_or("fixture is not an object")?;
    assert!(!cases.is_empty());
    for (name, case) in cases {
        let request = &case["request"];
        let path = request["path"].as_str().ok_or("case without path")?;
        let headers = header_map(&request["headers"])?;
        let body = request.get("body").ok_or("case without body")?;
        let (base, server) = serve_once("200 OK", "", json!({"ok": true}).to_string())?;
        let provider = RigProvider::new(base)?;
        let wire = WireRequest {
            path: path.to_owned(),
            headers: headers.clone(),
            body: body.clone(),
        };
        let reply = provider.send(&wire)?;
        let received = server
            .join()
            .map_err(|_| format!("{name}: stub panicked"))??;
        assert_eq!(reply.status, 200, "{name}");
        assert_eq!(reply.body, json!({"ok": true}), "{name}");
        assert_eq!(
            received.head.lines().next(),
            Some(format!("POST {path} HTTP/1.1").as_str()),
            "{name}: request line"
        );
        assert_eq!(
            received.body,
            serde_json::to_vec(body)?,
            "{name}: body bytes differ from the captured body"
        );
        let captured: BTreeMap<String, String> = received
            .head
            .lines()
            .skip(1)
            .filter_map(|line| {
                let (name, value) = line.split_once(':')?;
                Some((name.to_ascii_lowercase(), value.trim().to_owned()))
            })
            .collect();
        for (header, value) in &headers {
            assert_eq!(
                captured.get(&header.to_ascii_lowercase()),
                Some(value),
                "{name}: header {header}"
            );
        }
    }
    Ok(())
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

#[test]
fn redirect_is_returned_not_followed() -> TestResult {
    // The stub accepts one connection only. Following the redirect would need a
    // second one, which would fail the send, so a 302 reply proves it was not followed.
    let (base, server) = serve_once(
        "302 Found",
        "Location: http://127.0.0.1:1/elsewhere\r\n",
        json!({"moved": true}).to_string(),
    )?;
    let provider = RigProvider::new(base)?;
    let reply = provider.send(&WireRequest {
        path: "/v1/messages".to_owned(),
        headers: BTreeMap::new(),
        body: json!({"model": "m"}),
    })?;
    server.join().map_err(|_| "stub panicked")??;
    assert_eq!(reply.status, 302);
    assert_eq!(reply.body, json!({"moved": true}));
    Ok(())
}
