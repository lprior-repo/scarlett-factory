use std::collections::BTreeMap;
use std::error::Error;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::thread::{self, JoinHandle};

use factory_turn::controller_title::ControllerTitle;
use serde_json::Value;

const FIXTURE: &str = include_str!("fixtures/controller_title.json");

type TestResult = Result<(), Box<dyn Error>>;

#[derive(Debug, PartialEq)]
struct SeenRequest {
    method: String,
    path: String,
    headers: BTreeMap<String, String>,
    body: Value,
}

fn serve_once(
    listener: TcpListener,
    status: u64,
    content_type: String,
    response_body: String,
) -> JoinHandle<Result<SeenRequest, io::Error>> {
    thread::spawn(move || {
        let (stream, _) = listener.accept()?;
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
    })
}

#[test]
fn replays_captured_controller_title_request_and_response() -> TestResult {
    let fixture: Value = serde_json::from_str(FIXTURE)?;
    let config = &fixture["config"];
    let model = config["model"].as_str().ok_or("missing model")?;
    let api_key = config["apiKey"].as_str().ok_or("missing API key")?;
    let transcript = config["transcript"].as_str().ok_or("missing transcript")?;
    let expected_body = fixture["request"]["body"].clone();
    let expected_path = fixture["request"]["path"]
        .as_str()
        .ok_or("missing captured request path")?;
    let status = fixture["response"]["status"]
        .as_u64()
        .ok_or("missing captured status")?;
    let content_type = fixture["response"]["contentType"]
        .as_str()
        .ok_or("missing captured response content type")?
        .to_owned();
    let response_body = fixture["response"]["body"]
        .as_str()
        .ok_or("missing captured response body")?
        .to_owned();
    let expected_title = fixture["expectedTitle"]
        .as_str()
        .ok_or("missing expected title")?;
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let base_url = format!("http://{}/v1", listener.local_addr()?);
    let server = serve_once(listener, status, content_type, response_body);

    let actual_title = ControllerTitle::new(&base_url, api_key).generate(model, transcript)?;
    let seen = server.join().map_err(|_| "title server panicked")??;

    assert_eq!(seen.method, "POST");
    assert_eq!(seen.path, expected_path);
    assert_eq!(
        seen.headers.get("authorization"),
        Some(&format!("Bearer {api_key}"))
    );
    assert_eq!(
        seen.headers.get("content-type").map(String::as_str),
        Some("application/json")
    );
    assert_eq!(seen.body, expected_body);
    assert!(seen.body.get("stream").is_none());
    assert_eq!(actual_title.as_deref(), Some(expected_title));
    Ok(())
}
