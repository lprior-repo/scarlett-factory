//! Portable eval review page and optional feedback server (port of `generate_review.py`).

use std::collections::BTreeSet;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Result, bail};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use serde_json::{Value, json};
use walkdir::WalkDir;

use crate::pyval::{dumps_compact, dumps_pretty};
use crate::util::read_json;

/// The viewer template shipped next to the original script.
const VIEWER_TEMPLATE: &str =
    include_str!("../../../src/mastra/factory-skills/skill-writer/eval-viewer/viewer.html");

const TEXT_SUFFIXES: [&str; 12] = [
    ".txt", ".md", ".json", ".yaml", ".yml", ".csv", ".log", ".html", ".css", ".js", ".py", ".rs",
];

/// Largest feedback body the server accepts.
const MAX_BODY_BYTES: usize = 32 * 1024 * 1024;
/// Largest request line plus headers the server accepts.
const MAX_HEAD_BYTES: usize = 64 * 1024;
const IO_TIMEOUT: Duration = Duration::from_secs(10);

fn find_metadata(run_dir: &Path, stop: &Path) -> Value {
    let stop_parent = stop.parent();
    for parent in run_dir.ancestors() {
        if Some(parent) == stop_parent {
            break;
        }
        let candidate = parent.join("eval_metadata.json");
        if candidate.exists() {
            return read_json(&candidate).unwrap_or_else(|_| json!({}));
        }
    }
    json!({})
}

fn file_payload(path: &Path, display_name: &str) -> Result<Value> {
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let suffix = path
        .extension()
        .map(|ext| format!(".{}", ext.to_string_lossy().to_lowercase()))
        .unwrap_or_default();
    let mime = mime_guess::from_path(&name)
        .first_raw()
        .unwrap_or("application/octet-stream")
        .to_string();
    let raw = std::fs::read(path)?;
    if (TEXT_SUFFIXES.contains(&suffix.as_str()) || mime.starts_with("text/"))
        && let Ok(text) = std::str::from_utf8(&raw)
    {
        return Ok(json!({"name": display_name, "type": "text", "content": text}));
    }
    let b64 = STANDARD.encode(&raw);
    if mime.starts_with("image/") {
        return Ok(
            json!({"name": display_name, "type": "image", "data_uri": format!("data:{mime};base64,{b64}")}),
        );
    }
    if mime == "application/pdf" {
        return Ok(
            json!({"name": display_name, "type": "pdf", "data_uri": format!("data:{mime};base64,{b64}")}),
        );
    }
    Ok(json!({"name": display_name, "type": "binary", "data_b64": b64, "mime": mime}))
}

fn collect_run(run_dir: &Path, workspace: &Path) -> Result<Value> {
    let metadata = find_metadata(run_dir, workspace);
    let mut outputs = Vec::new();
    let transcript = run_dir.join("transcript.md");
    if transcript.exists() {
        outputs.push(file_payload(&transcript, "transcript.md")?);
    }
    let outputs_dir = run_dir.join("outputs");
    if outputs_dir.exists() {
        let mut files: Vec<PathBuf> = WalkDir::new(&outputs_dir)
            .min_depth(1)
            .into_iter()
            .filter_map(Result::ok)
            .map(walkdir::DirEntry::into_path)
            .filter(|path| path.is_file())
            .collect();
        files.sort();
        for path in files {
            let relative = path
                .strip_prefix(&outputs_dir)?
                .to_string_lossy()
                .into_owned();
            outputs.push(file_payload(&path, &relative)?);
        }
    }
    let grading_path = run_dir.join("grading.json");
    let grading = if grading_path.exists() {
        read_json(&grading_path)?
    } else {
        Value::Null
    };
    let rel_id = run_dir
        .strip_prefix(workspace)?
        .components()
        .map(|part| part.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/");
    Ok(json!({
        "id": rel_id,
        "prompt": metadata.get("prompt").cloned().unwrap_or_else(|| json!("")),
        "eval_id": metadata.get("eval_id").cloned().unwrap_or(Value::Null),
        "eval_name": metadata.get("eval_name").cloned().unwrap_or(Value::Null),
        "outputs": outputs,
        "grading": grading,
    }))
}

pub fn collect_data(workspace: &Path, skill_name: &str) -> Result<Value> {
    if !workspace.exists() {
        bail!("workspace not found: {}", workspace.display());
    }
    let run_dirs: BTreeSet<PathBuf> = WalkDir::new(workspace)
        .into_iter()
        .filter_map(Result::ok)
        .filter(|entry| entry.file_name() == "transcript.md")
        .filter_map(|entry| entry.path().parent().map(Path::to_path_buf))
        .collect();
    let runs = run_dirs
        .iter()
        .map(|run_dir| collect_run(run_dir, workspace))
        .collect::<Result<Vec<_>>>()?;
    let benchmark_path = workspace.join("benchmark.json");
    let benchmark = if benchmark_path.exists() {
        read_json(&benchmark_path)?
    } else {
        Value::Null
    };
    let name = if skill_name.is_empty() {
        workspace
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default()
    } else {
        skill_name.to_string()
    };
    Ok(json!({"skill_name": name, "runs": runs, "benchmark": benchmark}))
}

pub fn render_viewer(data: &Value) -> String {
    VIEWER_TEMPLATE.replace(
        "/*__EMBEDDED_DATA__*/",
        &format!("const EMBEDDED_DATA = {};", dumps_compact(data)),
    )
}

fn respond(stream: &mut TcpStream, status: u16, reason: &str, content_type: &str, body: &[u8]) {
    let head = format!(
        "HTTP/1.0 {status} {reason}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(body);
}

fn respond_json(stream: &mut TcpStream, status: u16, reason: &str, payload: &Value) {
    respond(
        stream,
        status,
        reason,
        "application/json",
        dumps_compact(payload).as_bytes(),
    );
}

fn respond_error(stream: &mut TcpStream, status: u16, reason: &str) {
    let body = format!(
        "<!DOCTYPE html><html><head><title>Error {status}</title></head><body><h1>Error response</h1><p>Error code: {status}</p><p>Message: {reason}.</p></body></html>"
    );
    respond(
        stream,
        status,
        reason,
        "text/html;charset=utf-8",
        body.as_bytes(),
    );
}

fn bad_json(stream: &mut TcpStream, message: &str) {
    respond_json(
        stream,
        400,
        "Bad Request",
        &json!({"ok": false, "error": message}),
    );
}

/// Read the request line and headers; `None` when the peer sent nothing usable.
fn read_head(reader: &mut BufReader<&mut TcpStream>) -> Option<(String, Vec<(String, String)>)> {
    let mut total = 0usize;
    let mut line = String::new();
    let mut head: Vec<String> = Vec::new();
    loop {
        line.clear();
        let read = reader
            .by_ref()
            .take((MAX_HEAD_BYTES - total + 1) as u64)
            .read_line(&mut line)
            .ok()?;
        total += read;
        if read == 0 || total > MAX_HEAD_BYTES {
            return None;
        }
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed.is_empty() && !head.is_empty() {
            break;
        }
        if !trimmed.is_empty() {
            head.push(trimmed.to_string());
        }
    }
    let request_line = head.remove(0);
    let headers = head
        .iter()
        .filter_map(|header| header.split_once(':'))
        .map(|(name, value)| (name.trim().to_ascii_lowercase(), value.trim().to_string()))
        .collect();
    Some((request_line, headers))
}

fn handle(mut stream: TcpStream, html_path: &Path, feedback_path: &Path) {
    let _ = stream.set_read_timeout(Some(IO_TIMEOUT));
    let _ = stream.set_write_timeout(Some(IO_TIMEOUT));
    let Ok(mut reader_stream) = stream.try_clone() else {
        return;
    };
    let mut reader = BufReader::new(&mut reader_stream);
    let Some((request_line, headers)) = read_head(&mut reader) else {
        respond_error(&mut stream, 400, "Bad Request");
        return;
    };
    let parts: Vec<&str> = request_line.split_whitespace().collect();
    let (method, path) = match parts.as_slice() {
        [method, path, _] | [method, path] => (*method, *path),
        _ => {
            respond_error(&mut stream, 400, "Bad Request");
            return;
        }
    };
    match method {
        "GET" => {
            if path == "/api/feedback" {
                let payload = if feedback_path.exists() {
                    read_json(feedback_path)
                        .unwrap_or_else(|_| json!({"reviews": [], "status": "new"}))
                } else {
                    json!({"reviews": [], "status": "new"})
                };
                respond_json(&mut stream, 200, "OK", &payload);
            } else {
                match std::fs::read(html_path) {
                    Ok(body) => respond(&mut stream, 200, "OK", "text/html; charset=utf-8", &body),
                    Err(_) => respond_error(&mut stream, 500, "Internal Server Error"),
                }
            }
        }
        "POST" => {
            if path != "/api/feedback" {
                respond_error(&mut stream, 404, "Not Found");
                return;
            }
            let length = headers
                .iter()
                .find(|(name, _)| name == "content-length")
                .map(|(_, value)| value.as_str())
                .unwrap_or("0");
            let Ok(length) = length.parse::<usize>() else {
                bad_json(&mut stream, "request body must be valid JSON");
                return;
            };
            if length > MAX_BODY_BYTES {
                respond_error(&mut stream, 413, "Payload Too Large");
                return;
            }
            let mut body = vec![0u8; length];
            if reader.read_exact(&mut body).is_err() {
                bad_json(&mut stream, "request body must be valid JSON");
                return;
            }
            let payload: Value = if body.is_empty() {
                json!({})
            } else {
                match std::str::from_utf8(&body)
                    .ok()
                    .and_then(|text| serde_json::from_str(text).ok())
                {
                    Some(payload) => payload,
                    None => {
                        bad_json(&mut stream, "request body must be valid JSON");
                        return;
                    }
                }
            };
            if !payload.is_object() {
                bad_json(&mut stream, "feedback payload must be a JSON object");
                return;
            }
            if std::fs::write(feedback_path, dumps_pretty(&payload) + "\n").is_err() {
                respond_error(&mut stream, 500, "Internal Server Error");
                return;
            }
            respond_json(&mut stream, 200, "OK", &json!({"ok": true}));
        }
        _ => respond_error(&mut stream, 501, "Not Implemented"),
    }
}

/// Serve the review page and feedback API until the process is stopped.
pub fn serve(listener: &TcpListener, html_path: &Path, feedback_path: &Path) {
    for stream in listener.incoming().flatten() {
        handle(stream, html_path, feedback_path);
    }
}
