use std::collections::BTreeMap;
use std::error::Error;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::sync::mpsc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use reqwest::header::{HeaderName, HeaderValue};
use scarlett_runtime::turn::ResolvedEndpoint;
use scarlett_runtime::turn::controller_title::ControllerTitle;
use serde_json::Value;



type TestResult = Result<(), Box<dyn Error>>;

#[derive(Debug, PartialEq)]
struct SeenRequest {
    method: String,
    path: String,
    headers: BTreeMap<String, String>,
    body: Value,
}

fn idle() -> Arc<AtomicBool> {
    Arc::new(AtomicBool::new(false))
}

fn answer_request(
    stream: TcpStream,
    status: u64,
    content_type: &str,
    response_body: &str,
) -> io::Result<SeenRequest> {
    let mut reader = BufReader::new(stream);
    let mut request_line = String::new();
    reader.read_line(&mut request_line)?;
    let mut parts = request_line.split_whitespace();
    let method = parts
        .next()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "missing method"))?
        .to_owned();
    let path = parts
        .next()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "missing path"))?
        .to_owned();
    let mut headers = BTreeMap::new();
    loop {
        let mut line = String::new();
        reader.read_line(&mut line)?;
        let line = line.trim_end_matches(['\r', '\n']);
        if line.is_empty() {
            break;
        }
        let (name, value) = line
            .split_once(':')
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "invalid header"))?;
        headers.insert(name.trim().to_ascii_lowercase(), value.trim().to_owned());
    }
    let body_length = headers
        .get("content-length")
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "missing content-length"))?
        .parse::<usize>()
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    let mut request_body = vec![0; body_length];
    reader.read_exact(&mut request_body)?;
    let body = serde_json::from_slice(&request_body)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    let response_bytes = response_body.as_bytes();
    write!(
        reader.get_mut(),
        "HTTP/1.1 {status} OK\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        response_bytes.len()
    )?;
    reader.get_mut().write_all(response_bytes)?;
    Ok(SeenRequest {
        method,
        path,
        headers,
        body,
    })
}

fn serve_once(
    listener: TcpListener,
    status: u64,
    content_type: String,
    response_body: String,
) -> JoinHandle<Result<SeenRequest, io::Error>> {
    thread::spawn(move || {
        let (stream, _) = listener.accept()?;
        answer_request(stream, status, &content_type, &response_body)
    })
}







fn title_cancel_peer(
    listener: TcpListener,
    seen: mpsc::SyncSender<SeenRequest>,
    release: mpsc::Receiver<()>,
) -> std::io::Result<()> {
    listener.set_nonblocking(true)?;
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        match listener.accept() {
            Ok((stream, _)) => {
                let request = answer_request(stream, 200, "application/json", "")?;
                seen.send(request).map_err(std::io::Error::other)?;
            }
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                if release.try_recv().is_ok() {
                    return Ok(());
                }
                if Instant::now() >= deadline {
                    return Ok(());
                }
                thread::sleep(Duration::from_millis(10));
            }
            Err(error) => return Err(error),
        }
    }
}

#[test]
fn single_line_json_above_sse_line_limit_is_still_buffered() -> TestResult {
    let padding = "x".repeat(300 * 1024);
    let response_body = format!(
        "{{\"choices\":[{{\"finish_reason\":\"stop\",\"index\":0,\"message\":{{\"content\":\"{padding}\",\"role\":\"assistant\"}}}}],\"created\":1700000000,\"id\":\"chatcmpl_large\",\"model\":\"echo\",\"object\":\"chat.completion\"}}"
    );
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let base_url = format!("http://{}/v1", listener.local_addr()?);
    let server = serve_once(listener, 200, "application/json".to_owned(), response_body);
    let title = ControllerTitle::new(&base_url, "test-key")?.generate(
        "echo",
        "User: large title\nAssistant: ok",
        &idle(),
    )?;
    assert_eq!(title.as_deref(), Some(padding.as_str()));
    server.join().map_err(|_| "title server panicked")??;
    Ok(())
}
