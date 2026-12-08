//! Native `view` tool (`mastra_workspace_read_file`) under the workspace root `<cwd>/src/mastra/public`.
//! Contract: `@mastra/core/dist/workspace-DFqhWFet.js` read_file execute (`9110-9215`),
//! `extractLines`/`extractLinesWithLimit`/`formatWithLineNumbers`, and the zod input schema.
//! Anything outside the probed subset (media, other extensions, other encodings, oversize output,
//! other path shapes) is not answered here and goes to the original proxy.

use std::fs;
use std::path::Path;

use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use serde_json::{Map, Value, json};

use super::native_json;

/// Extensions whose original MIME type is `text/*` in the tool's MIME table.
const TEXT_EXTENSIONS: [&str; 10] = ["txt", "md", "mdx", "csv", "toml", "yaml", "yml", "log", "env", "ini"];
/// Extensions whose original MIME type is `application/x-binary` (not text-like, not media).
const BINARY_EXTENSIONS: [&str; 2] = ["bin", "dat"];
/// Largest file read natively; larger files go to the original.
const MAX_FILE_BYTES: u64 = 1 << 20;
/// Largest output produced natively; the original truncates beyond its token limit.
const MAX_OUTPUT_BYTES: usize = 2000;
const BINARY_MIME: &str = "application/x-binary";

/// Serves `view` natively. `None` means the original must answer.
pub(super) fn execute(data: &Value, headers: &HeaderMap) -> Option<Response> {
    let object = data.as_object()?;
    let path = object.get("path")?.as_str()?;
    let encoding = encoding(object)?;
    let show_line_numbers = match object.get("showLineNumbers") {
        None => true,
        Some(value) => value.as_bool()?,
    };
    let bounds = match bounds(data, object)? {
        Ok(bounds) => bounds,
        Err(body) => return Some(native_json(StatusCode::OK, body, headers)),
    };
    let root = std::env::current_dir().ok()?.join("src/mastra/public");
    let request = Request {
        path,
        encoding,
        offset: bounds.0,
        limit: bounds.1,
        show_line_numbers,
    };
    match read_file(&root, &request) {
        Ok(Output::Text(text)) => Some(native_json(StatusCode::OK, Value::String(text), headers)),
        Ok(Output::Error(message)) => Some(native_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "error": message }),
            headers,
        )),
        Err(Proxy) => None,
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Encoding {
    Utf8,
    Hex,
    Base64,
}

struct Request<'a> {
    path: &'a str,
    encoding: Encoding,
    offset: Option<u64>,
    limit: Option<u64>,
    show_line_numbers: bool,
}

/// Successful answers: a text body (200 string) or an `{ error }` body (500).
enum Output {
    Text(String),
    Error(String),
}

/// Marker for requests the original answers in a way this executor does not reproduce.
struct Proxy;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Text,
    Binary,
}

fn encoding(object: &Map<String, Value>) -> Option<Encoding> {
    match object.get("encoding") {
        None => Some(Encoding::Utf8),
        Some(value) => match value.as_str()? {
            "utf-8" | "utf8" => Some(Encoding::Utf8),
            "hex" => Some(Encoding::Hex),
            "base64" => Some(Encoding::Base64),
            _ => None,
        },
    }
}

/// `Ok((offset, limit))` for valid input; `Err(body)` for the zod `min(1)` validation error the
/// original returns as a 200 object; `None` for input shapes left to the original.
fn bounds(data: &Value, object: &Map<String, Value>) -> Option<Result<(Option<u64>, Option<u64>), Value>> {
    let mut values = [None, None];
    let mut failed: Vec<&str> = Vec::new();
    for (index, key) in ["offset", "limit"].into_iter().enumerate() {
        match object.get(key) {
            None => {}
            Some(value) => match value.as_i64()? {
                number if number >= 1 => values[index] = Some(number as u64),
                _ => failed.push(key),
            },
        }
    }
    if failed.is_empty() {
        return Some(Ok((values[0], values[1])));
    }
    let lines: Vec<String> = failed
        .iter()
        .map(|key| format!("- {key}: Too small: expected number to be >=1"))
        .collect();
    let arguments = serde_json::to_string_pretty(data).ok()?;
    let message = format!(
        "Tool input validation failed for mastra_workspace_read_file. Please fix the following errors and try again:\n{}\n\nProvided arguments: {arguments}",
        lines.join("\n")
    );
    let fields: Map<String, Value> = failed
        .iter()
        .map(|key| {
            (
                (*key).to_owned(),
                json!({ "errors": ["Too small: expected number to be >=1"], "fields": {} }),
            )
        })
        .collect();
    Some(Err(json!({
        "error": true,
        "message": message,
        "validationErrors": { "errors": [], "fields": fields },
    })))
}

fn read_file(root: &Path, request: &Request<'_>) -> Result<Output, Proxy> {
    let path = request.path;
    match check_lexical(path)? {
        Some(message) => return Ok(Output::Error(message)),
        None => {}
    }
    let full = root.join(path);
    match fs::symlink_metadata(&full) {
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(Output::Error(format!("File not found: {path}")));
        }
        Err(_) => return Err(Proxy),
    }
    let canonical = fs::canonicalize(&full).map_err(|_| Proxy)?;
    let canonical_root = fs::canonicalize(root).map_err(|_| Proxy)?;
    if !canonical.starts_with(&canonical_root) {
        return Ok(Output::Error(format!("Permission denied: access on {path}")));
    }
    let metadata = fs::metadata(&canonical).map_err(|_| Proxy)?;
    if metadata.is_dir() {
        return Ok(Output::Error(format!("Path is a directory: {path}")));
    }
    if !metadata.is_file() || metadata.len() > MAX_FILE_BYTES {
        return Err(Proxy);
    }
    let kind = kind_of(path).ok_or(Proxy)?;
    let bytes = fs::read(&canonical).map_err(|_| Proxy)?;
    let size = bytes.len();
    match (request.encoding, kind) {
        (Encoding::Utf8, Kind::Text) => {
            let content = std::str::from_utf8(&bytes).map_err(|_| Proxy)?;
            render(path, content, size, request)
        }
        (Encoding::Utf8, Kind::Binary) if request.offset.is_none() && request.limit.is_none() => {
            Ok(Output::Text(binary_message(path, size)))
        }
        (Encoding::Utf8, Kind::Binary) => Err(Proxy),
        (Encoding::Hex | Encoding::Base64, _) => {
            let encoded = match request.encoding {
                Encoding::Hex => bytes.iter().map(|byte| format!("{byte:02x}")).collect::<String>(),
                _ => base64_encode(&bytes),
            };
            let label = if request.encoding == Encoding::Hex { "hex" } else { "base64" };
            let output = format!("{path} ({size} bytes, {label})\n{encoded}");
            if output.len() > MAX_OUTPUT_BYTES {
                return Err(Proxy);
            }
            Ok(Output::Text(output))
        }
    }
}

fn binary_message(path: &str, size: usize) -> String {
    format!(
        "{path} ({size} bytes, {BINARY_MIME}) \u{2014} binary file not readable as text. Pass an explicit `encoding` (e.g. `base64`) to read the raw bytes, or configure `mediaTypes` on the read_file tool to surface it as a media part."
    )
}

fn kind_of(path: &str) -> Option<Kind> {
    let extension = Path::new(path).extension()?.to_str()?.to_ascii_lowercase();
    if TEXT_EXTENSIONS.contains(&extension.as_str()) {
        Some(Kind::Text)
    } else if BINARY_EXTENSIONS.contains(&extension.as_str()) {
        Some(Kind::Binary)
    } else {
        None
    }
}

/// Rejects absolute paths and `..` escapes exactly as the original does (`Some(message)`); anything
/// else odd is left to the original.
fn check_lexical(path: &str) -> Result<Option<String>, Proxy> {
    if path.starts_with('/') {
        return Ok(Some(format!(
            "Permission denied: access (path is outside the workspace; use a path relative to the workspace root, without a leading \"/\") on {path}"
        )));
    }
    if path.is_empty() || path.contains(['\\', '\0']) {
        return Err(Proxy);
    }
    let mut seen_name = false;
    for segment in path.split('/') {
        match segment {
            "" | "." => return Err(Proxy),
            ".." if !seen_name => return Ok(Some(format!("Permission denied: access on {path}"))),
            ".." => return Err(Proxy),
            _ => seen_name = true,
        }
    }
    Ok(None)
}

/// `extractLines` + `formatWithLineNumbers` + the header of the original read.
fn render(path: &str, content: &str, size: usize, request: &Request<'_>) -> Result<Output, Proxy> {
    let all_lines: Vec<&str> = content.split('\n').collect();
    let total = all_lines.len() as u64;
    let start = request.offset.unwrap_or(1);
    let end = match request.limit {
        Some(limit) => start.saturating_add(limit - 1).min(total),
        None => total,
    };
    let has_line_range = request.offset.is_some() || request.limit.is_some();
    let (body, shown_start, shown_end) = if start > end {
        (String::new(), 0, 0)
    } else {
        let slice = &all_lines[(start - 1) as usize..end as usize];
        (slice.join("\n"), start, end)
    };
    let formatted = if request.show_line_numbers && shown_start != 0 {
        format_with_line_numbers(&body, shown_start)
    } else {
        body
    };
    let header = if has_line_range {
        format!("{path} (lines {shown_start}-{shown_end} of {total}, {size} bytes)")
    } else {
        format!("{path} ({size} bytes)")
    };
    let output = format!("{header}\n{formatted}");
    if output.len() > MAX_OUTPUT_BYTES {
        return Err(Proxy);
    }
    Ok(Output::Text(output))
}

fn format_with_line_numbers(content: &str, start_line: u64) -> String {
    let line_count = content.split('\n').count() as u64;
    let max_line = start_line + line_count - 1;
    let pad = std::cmp::max(6, max_line.to_string().len() + 1);
    content
        .split('\n')
        .enumerate()
        .map(|(index, line)| format!("{:>pad$}\u{2192}{line}", start_line + index as u64, pad = pad))
        .collect::<Vec<_>>()
        .join("\n")
}

fn base64_encode(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b = [chunk[0], *chunk.get(1).unwrap_or(&0), *chunk.get(2).unwrap_or(&0)];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        for index in 0..4 {
            if index <= chunk.len() {
                out.push(char::from(ALPHABET[((n >> (18 - 6 * index)) & 0x3f) as usize]));
            } else {
                out.push('=');
            }
        }
    }
    out
}
