//! Exercise the loopback feed while the card PATCH fixture server is running.

use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};

const HOST: &str = "127.0.0.1";
const PROJECT: &str = "a1000000-0000-4000-8000-000000000001";
const OTHER: &str = "a1000000-0000-4000-8000-000000000002";
const FOREIGN: &str = "a1000000-0000-4000-8000-000000000007";
const ABSENT: &str = "a1000000-0000-4000-8000-ffffffffffff";
const CARD: &str = "72000000-0000-4000-8000-000000000012";
const MANUAL: &str = "72000000-0000-4000-8000-000000000011";
const FRAME: &[u8] = b"event: feed\ndata: {}\n\n";
const TIMEOUT: Duration = Duration::from_secs(5);

type Headers = Vec<(String, String)>;

fn header<'a>(headers: &'a Headers, name: &str) -> Option<&'a str> {
    headers
        .iter()
        .find(|(key, _)| key.eq_ignore_ascii_case(name))
        .map(|(_, value)| value.as_str())
}

fn cards_path() -> String {
    format!("/web/factory/projects/{PROJECT}/work-items")
}

fn feed_path(project: &str) -> String {
    format!("/web/factory/projects/{project}/feed-events")
}

fn open(
    port: u16,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: Option<&str>,
) -> Result<TcpStream> {
    let mut stream =
        TcpStream::connect((HOST, port)).with_context(|| format!("connect {HOST}:{port}"))?;
    stream.set_read_timeout(Some(TIMEOUT))?;
    stream.set_write_timeout(Some(TIMEOUT))?;
    let mut head =
        format!("{method} {path} HTTP/1.1\r\nHost: {HOST}:{port}\r\nAccept-Encoding: identity\r\n");
    for (name, value) in headers {
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    if let Some(body) = body {
        head.push_str(&format!("Content-Length: {}\r\n", body.len()));
    }
    head.push_str("\r\n");
    stream.write_all(head.as_bytes())?;
    if let Some(body) = body {
        stream.write_all(body.as_bytes())?;
    }
    Ok(stream)
}

fn read_head<R: BufRead>(reader: &mut R) -> Result<(u16, Headers)> {
    let mut status_line = String::new();
    reader.read_line(&mut status_line)?;
    let status = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|code| code.parse::<u16>().ok())
        .with_context(|| format!("malformed status line {status_line:?}"))?;
    let mut headers = Vec::new();
    loop {
        let mut line = String::new();
        ensure!(
            reader.read_line(&mut line)? != 0,
            "connection closed inside response head"
        );
        let line = line.trim_end_matches(['\r', '\n']);
        if line.is_empty() {
            return Ok((status, headers));
        }
        if let Some((name, value)) = line.split_once(':') {
            headers.push((name.trim().to_string(), value.trim().to_string()));
        }
    }
}

/// A chunked response body exposed as a line reader.
struct ChunkedLines {
    reader: BufReader<TcpStream>,
    pending: Vec<u8>,
    finished: bool,
}

impl ChunkedLines {
    fn fill(&mut self) -> io::Result<()> {
        let mut size_line = String::new();
        if self.reader.read_line(&mut size_line)? == 0 {
            self.finished = true;
            return Ok(());
        }
        let digits = size_line.trim().split(';').next().unwrap_or("");
        let size = usize::from_str_radix(digits, 16).map_err(|_| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("bad chunk size {size_line:?}"),
            )
        })?;
        if size == 0 {
            self.finished = true;
            return Ok(());
        }
        let mut chunk = vec![0; size];
        self.reader.read_exact(&mut chunk)?;
        let mut crlf = [0; 2];
        self.reader.read_exact(&mut crlf)?;
        self.pending.extend_from_slice(&chunk);
        Ok(())
    }

    fn read_line(&mut self) -> io::Result<Vec<u8>> {
        loop {
            if let Some(end) = self.pending.iter().position(|byte| *byte == b'\n') {
                return Ok(self.pending.drain(..=end).collect());
            }
            if self.finished {
                return Ok(std::mem::take(&mut self.pending));
            }
            self.fill()?;
        }
    }

    fn read_frame(&mut self, lines: usize) -> io::Result<Vec<u8>> {
        let mut frame = Vec::new();
        for _ in 0..lines {
            frame.extend(self.read_line()?);
        }
        Ok(frame)
    }
}

fn read_body(reader: &mut BufReader<TcpStream>, status: u16, headers: &Headers) -> Result<Vec<u8>> {
    if status == 304 || status == 204 {
        return Ok(Vec::new());
    }
    let mut body = Vec::new();
    if header(headers, "Transfer-Encoding")
        .is_some_and(|value| value.eq_ignore_ascii_case("chunked"))
    {
        loop {
            let mut size_line = String::new();
            ensure!(
                reader.read_line(&mut size_line)? != 0,
                "truncated chunked body"
            );
            let size = usize::from_str_radix(size_line.trim().split(';').next().unwrap_or(""), 16)
                .with_context(|| format!("bad chunk size {size_line:?}"))?;
            if size == 0 {
                break;
            }
            let mut chunk = vec![0; size];
            reader.read_exact(&mut chunk)?;
            body.extend(chunk);
            let mut crlf = [0; 2];
            reader.read_exact(&mut crlf)?;
        }
    } else if let Some(length) = header(headers, "Content-Length") {
        body.resize(length.parse::<usize>().context("bad Content-Length")?, 0);
        reader.read_exact(&mut body)?;
    } else {
        reader.read_to_end(&mut body)?;
    }
    Ok(body)
}

fn request(
    port: u16,
    method: &str,
    path: &str,
    status: u16,
    body: Option<&str>,
    headers: &[(&str, &str)],
) -> Result<(Headers, Vec<u8>)> {
    let mut reader = BufReader::new(open(port, method, path, headers, body)?);
    let (actual, response_headers) = read_head(&mut reader)?;
    let payload = read_body(&mut reader, actual, &response_headers)?;
    ensure!(
        actual == status,
        "{method} {path} answered {actual}, wanted {status}: {}",
        String::from_utf8_lossy(&payload)
    );
    Ok((response_headers, payload))
}

fn subscriber(port: u16, project: &str, last_event_id: Option<&str>) -> Result<ChunkedLines> {
    let mut headers = vec![("Accept", "text/event-stream")];
    if let Some(id) = last_event_id {
        headers.push(("Last-Event-ID", id));
    }
    let mut reader = BufReader::new(open(port, "GET", &feed_path(project), &headers, None)?);
    let (status, response_headers) = read_head(&mut reader)?;
    ensure!(status == 200, "{project} feed answered {status}");
    for (name, value) in [
        ("Content-Type", "text/event-stream"),
        ("Cache-Control", "no-cache"),
        ("Transfer-Encoding", "chunked"),
        ("Connection", "keep-alive"),
    ] {
        ensure!(
            header(&response_headers, name) == Some(value),
            "{name} was {:?}, headers {response_headers:?}",
            header(&response_headers, name)
        );
    }
    let mut feed = ChunkedLines {
        reader,
        pending: Vec::new(),
        finished: false,
    };
    let ping = feed.read_frame(2)?;
    ensure!(ping == b": ping\n\n", "{project} first frame was {ping:?}");
    Ok(feed)
}

fn expect_no_frame(feed: &mut ChunkedLines, context: &str) -> Result<()> {
    feed.reader
        .get_ref()
        .set_read_timeout(Some(Duration::from_millis(300)))?;
    match feed.read_line() {
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
            ) =>
        {
            Ok(())
        }
        Err(error) => Err(error.into()),
        Ok(line) => bail!("{context}: {line:?}"),
    }
}

fn expect_frame(feed: &mut ChunkedLines) -> Result<()> {
    let frame = feed.read_frame(3)?;
    ensure!(frame == FRAME, "unexpected feed frame {frame:?}");
    Ok(())
}

fn patch(port: u16, body: &Value, status: u16, card: &str) -> Result<Vec<u8>> {
    let origin = format!("http://{HOST}:{port}");
    Ok(request(
        port,
        "PATCH",
        &format!("/web/factory/work-items/{card}"),
        status,
        Some(&serde_json::to_string(body)?),
        &[("Content-Type", "application/json"), ("Origin", &origin)],
    )?
    .1)
}

fn conditional(port: u16, etag: &str, status: u16) -> Result<(Headers, Vec<u8>)> {
    request(
        port,
        "GET",
        &cards_path(),
        status,
        None,
        &[("If-None-Match", etag)],
    )
}

fn patched_title(port: u16, title: &str) -> Result<()> {
    let body: Value = serde_json::from_slice(&patch(port, &json!({ "title": title }), 200, CARD)?)?;
    ensure!(
        body["workItem"]["title"] == json!(title),
        "patch answered {body}"
    );
    Ok(())
}

fn run(port: u16) -> Result<()> {
    for project in ["invalid", FOREIGN, ABSENT] {
        let (_, body) = request(port, "GET", &feed_path(project), 404, None, &[])?;
        let parsed: Value = serde_json::from_slice(&body)?;
        ensure!(
            parsed == json!({ "error": "Project not found" }),
            "{project}: {parsed}"
        );
    }

    let (old_headers, _) = request(port, "GET", &cards_path(), 200, None, &[])?;
    let old_tag = header(&old_headers, "ETag")
        .context("board response lacks ETag")?
        .to_string();
    ensure!(!old_tag.is_empty(), "empty board ETag");
    ensure!(
        conditional(port, &old_tag, 304)?.1.is_empty(),
        "304 carried a body"
    );

    let title = "Live feed title";
    let mut first = subscriber(port, PROJECT, None)?;
    let mut second = subscriber(port, PROJECT, None)?;
    let mut other = subscriber(port, OTHER, None)?;
    patched_title(port, title)?;
    expect_frame(&mut first)?;
    expect_frame(&mut second)?;
    expect_no_frame(
        &mut other,
        "another local project must not receive the edit",
    )?;
    let (after, body) = conditional(port, &old_tag, 200)?;
    let board: Value = serde_json::from_slice(&body)?;
    let card = board["workItems"]
        .as_array()
        .and_then(|cards| cards.iter().find(|card| card["id"] == json!(CARD)))
        .context("edited card missing from board")?;
    ensure!(
        card["title"] == json!(title),
        "board kept title {}",
        card["title"]
    );
    let new_tag = header(&after, "ETag")
        .context("edited board lacks ETag")?
        .to_string();
    ensure!(
        !new_tag.is_empty() && new_tag != old_tag,
        "ETag did not change after the edit"
    );
    drop((first, second, other));

    let mut reconnected = subscriber(port, PROJECT, Some("0"))?;
    expect_no_frame(
        &mut reconnected,
        "an old Last-Event-ID must not replay the edit",
    )?;
    drop(reconnected);
    let mut quiet = subscriber(port, PROJECT, None)?;
    patched_title(port, title)?;
    expect_no_frame(&mut quiet, "an unchanged edit must not wake the board")?;
    drop(quiet);
    ensure!(
        conditional(port, &new_tag, 304)?.1.is_empty(),
        "304 carried a body"
    );
    let mut quiet = subscriber(port, PROJECT, None)?;
    patch(
        port,
        &json!({ "title": "Rolled back feed edit", "metadata": { "reject": true } }),
        500,
        MANUAL,
    )?;
    expect_no_frame(&mut quiet, "a rolled-back edit must not wake the board")?;
    drop(quiet);
    ensure!(
        conditional(port, &new_tag, 304)?.1.is_empty(),
        "304 carried a body"
    );

    println!(
        "Matched feed errors, initial ping, two listeners, project scope, reconnect, no-op and rollback silence, and board ETag."
    );
    Ok(())
}

fn main() -> std::process::ExitCode {
    let port = std::env::args()
        .nth(1)
        .and_then(|value| value.parse::<u16>().ok());
    let Some(port) = port else {
        eprintln!("usage: factory-feed-checks <port>");
        return std::process::ExitCode::from(2);
    };
    match run(port) {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("factory-feed-checks: {error:#}");
            std::process::ExitCode::FAILURE
        }
    }
}
