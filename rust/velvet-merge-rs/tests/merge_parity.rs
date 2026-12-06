//! Effect parity of `velvet-merge merge --once` against output recorded from the
//! original `scripts/velvet-merge.ts` (see `tests/fixtures/scenarios.json`).
//! Only the read-only work-item polling path is exercised; scenarios that would
//! reach git/gh are deliberately excluded so the test never touches real repositories.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::thread;

use serde_json::Value;

type TestResult = Result<(), Box<dyn std::error::Error>>;

struct Outcome {
    exit: i32,
    requests: Vec<String>,
    stdout: String,
}

fn serve_and_run(
    responses: &serde_json::Map<String, Value>,
) -> Result<Outcome, Box<dyn std::error::Error>> {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let port = listener.local_addr()?.port();
    let seen = Arc::new(Mutex::new(Vec::<String>::new()));
    let table = responses.clone();
    let log = Arc::clone(&seen);
    thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let mut reader = BufReader::new(stream);
            let mut first = String::new();
            if reader.read_line(&mut first).is_err() {
                continue;
            }
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                    break;
                }
            }
            let mut parts = first.split_whitespace();
            let (method, path) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""));
            if let Ok(mut log) = log.lock() {
                log.push(format!("{method} {path}"));
            }
            let project = path.split('/').nth(4).unwrap_or("");
            let (status, body) = match table.get(project).and_then(Value::as_array) {
                Some(rule) => (
                    rule[0].as_u64().unwrap_or(200),
                    rule[1].as_str().unwrap_or("").to_owned(),
                ),
                None => (404, "{\"error\":\"not found\"}".to_owned()),
            };
            let reason = if status == 200 { "OK" } else { "Error" };
            let response = format!(
                "HTTP/1.1 {status} {reason}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
            let mut stream = reader.into_inner();
            let _ = stream.write_all(response.as_bytes());
        }
    });

    let home = tempfile_dir()?;
    let mut child = Command::new(env!("CARGO_BIN_EXE_velvet-merge"))
        .args(["merge", "--once"])
        .env("HOME", &home)
        .env("FACTORY_URL", format!("http://127.0.0.1:{port}"))
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()?;
    let mut stdout = String::new();
    if let Some(mut pipe) = child.stdout.take() {
        pipe.read_to_string(&mut stdout)?;
    }
    let status = child.wait()?;
    let _ = std::fs::remove_dir_all(&home);
    let requests = seen.lock().map(|log| log.clone()).unwrap_or_default();
    Ok(Outcome {
        exit: status.code().unwrap_or(-1),
        requests,
        stdout,
    })
}

fn tempfile_dir() -> Result<std::path::PathBuf, std::io::Error> {
    let dir = std::env::temp_dir().join(format!(
        "velvet-merge-parity-{}-{:?}",
        std::process::id(),
        thread::current().id()
    ));
    std::fs::create_dir_all(&dir)?;
    Ok(dir)
}

/// Drops the leading ISO timestamp the worker prefixes to every log line.
fn without_timestamp(line: &str) -> &str {
    line.split_once(' ').map_or(line, |(_, rest)| rest)
}

fn check(name: &str, compare_message: bool) -> TestResult {
    let fixtures: Value = serde_json::from_str(include_str!("fixtures/scenarios.json"))?;
    let scenario = &fixtures["scenarios"][name];
    let responses = scenario["responses"].as_object().ok_or("responses")?;
    let outcome = serve_and_run(responses)?;
    let expected: Vec<&str> = scenario["requests"]
        .as_array()
        .ok_or("requests")?
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert_eq!(outcome.requests, expected, "{name}: request sequence");
    assert_eq!(
        i64::from(outcome.exit),
        scenario["exit"].as_i64().ok_or("exit")?,
        "{name}: exit"
    );
    match scenario["first_stdout_line"].as_str() {
        None => assert!(
            outcome.stdout.trim().is_empty(),
            "{name}: stdout {:?}",
            outcome.stdout
        ),
        Some(line) if compare_message => {
            let first = outcome.stdout.lines().next().ok_or("stdout line")?;
            assert_eq!(without_timestamp(first), line, "{name}: first stdout line");
        }
        Some(_) => assert!(
            outcome
                .stdout
                .lines()
                .next()
                .is_some_and(|l| without_timestamp(l).starts_with("pass failed:")),
            "{name}: stdout {:?}",
            outcome.stdout
        ),
    }
    Ok(())
}

#[test]
fn empty_boards_poll_both_lanes_and_exit_clean() -> TestResult {
    check("empty", true)
}

#[test]
fn http_503_fails_the_pass_with_the_original_message() -> TestResult {
    check("http_503", true)
}

/// Request sequence, exit status and the `pass failed:` prefix match the original; the
/// V8 `SyntaxError` wording is a known divergence recorded in the fixture.
#[test]
fn malformed_json_fails_the_pass() -> TestResult {
    check("malformed_json", false)
}
