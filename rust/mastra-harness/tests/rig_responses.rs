//! `build_turn_model` against a loopback server: each wire's key headers and JSON body reach the
//! server, and the status, body and transport failure come back as `ProviderResponse` variants.

use std::error::Error;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::mpsc;
use std::thread;

use mastra_harness::request::Wire;
use mastra_harness::rig::turn_model;
use mastra_harness::{Provider, ProviderResponse};
use serde_json::{Value, json};

type TestResult = Result<(), Box<dyn Error>>;

const SSE: &str = "event: response.completed\ndata: {}\n\n";

/// Serves one exchange with `status` and `reply`; the captured head and body arrive on the
/// returned channel. Returns the base URL of the server.
fn serve_once(
    status: &'static str,
    reply: &'static str,
) -> io::Result<(String, mpsc::Receiver<(String, String)>)> {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let base = format!("http://{}", listener.local_addr()?);
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let Ok((mut stream, _)) = listener.accept() else {
            return;
        };
        let Ok(captured) = read_request(&stream) else {
            return;
        };
        let _ = tx.send(captured);
        let response = format!(
            "HTTP/1.1 {status}\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{reply}",
            reply.len()
        );
        let _ = stream.write_all(response.as_bytes());
    });
    Ok((base, rx))
}

fn read_request(stream: &TcpStream) -> io::Result<(String, String)> {
    let mut reader = BufReader::new(stream);
    let mut head = String::new();
    let mut length = 0;
    loop {
        let mut line = String::new();
        reader.read_line(&mut line)?;
        if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
            length = value.trim().parse().unwrap_or(0);
        }
        let end = line == "\r\n";
        head.push_str(&line);
        if end {
            break;
        }
    }
    let mut body = vec![0; length];
    reader.read_exact(&mut body)?;
    Ok((head, String::from_utf8_lossy(&body).into_owned()))
}

#[tokio::test]
async fn responses_success_sends_bearer_key_and_json_body_and_returns_sse_text() -> TestResult {
    let (base, captured) = serve_once("200 OK", SSE)?;
    let provider = turn_model("test-model", base, "test-key")?;
    let body = json!({"model": "gpt-4o-mini", "stream": true});

    let reply = provider.post(Wire::Responses, &body).await;

    let (head, sent) = captured.recv()?;
    assert!(head.starts_with("POST /v1/responses HTTP/1.1"), "{head}");
    assert!(
        head.to_ascii_lowercase()
            .contains("authorization: bearer test-key")
    );
    assert_eq!(serde_json::from_str::<Value>(&sent)?, body);
    let ProviderResponse::Ok { body } = reply else {
        return Err("expected Ok".into());
    };
    assert_eq!(body, SSE);
    Ok(())
}

#[tokio::test]
async fn messages_success_sends_key_version_and_tools_beta_headers() -> TestResult {
    let (base, captured) = serve_once("200 OK", SSE)?;
    let provider = turn_model("test-model", base, "sk-test")?;
    let body = json!({"model": "claude-haiku-5-5", "stream": true});

    let reply = provider.post(Wire::Anthropic, &body).await;

    let (head, sent) = captured.recv()?;
    let head = head.to_ascii_lowercase();
    assert!(head.starts_with("post /v1/messages http/1.1"), "{head}");
    assert!(head.contains("x-api-key: sk-test"), "{head}");
    assert!(head.contains("anthropic-version: 2023-06-01"), "{head}");
    assert!(
        head.contains("anthropic-beta: structured-outputs-2025-11-13"),
        "{head}"
    );
    assert!(!head.contains("authorization:"), "{head}");
    assert_eq!(serde_json::from_str::<Value>(&sent)?, body);
    assert!(matches!(reply, ProviderResponse::Ok { .. }));
    Ok(())
}

#[tokio::test]
async fn error_status_returns_captured_http_response() -> TestResult {
    let (base, _captured) = serve_once("500 Internal Server Error", r#"{"error":"boom"}"#)?;
    let provider = turn_model("test-model", base.clone(), "k")?;

    let ProviderResponse::Http {
        url, status, body, ..
    } = provider.post(Wire::Responses, &json!({})).await
    else {
        return Err("expected Http".into());
    };
    assert_eq!(url, format!("{base}/v1/responses"));
    assert_eq!(status, 500);
    assert_eq!(body, r#"{"error":"boom"}"#);
    Ok(())
}

#[tokio::test]
async fn refused_connection_returns_transport_failure() -> TestResult {
    let port = TcpListener::bind("127.0.0.1:0")?.local_addr()?.port();
    let provider = turn_model("test-model", format!("http://127.0.0.1:{port}"), "k")?;

    let ProviderResponse::Transport { message } = provider.post(Wire::Responses, &json!({})).await
    else {
        return Err("expected Transport".into());
    };
    assert!(!message.is_empty());
    Ok(())
}
