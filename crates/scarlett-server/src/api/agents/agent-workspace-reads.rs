use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use base64::Engine;
use chrono::{DateTime, SecondsFormat, Utc};
use rustix::io::Errno;
use scarlett_runtime::session_runtime::workspace_fs::{Checkout, FsError, WorkspacePath};
use serde_json::{Map, Value, json};
use std::fmt::Write as _;

use super::{ProjectReads, native_json};

const MAX_READ_BYTES: usize = 3 * 1024 * 1024;
const MAX_ARGUMENT_BYTES: usize = 2048;
const MAX_LINE_NUMBER: u64 = 9_007_199_254_740_991;

#[path = "agent-workspace-search.rs"]
mod search;

pub(super) async fn execute(
    storage: &ProjectReads,
    tool_id: &str,
    request: axum::extract::Request,
) -> Response {
    use crate::units::request_auth::{RequestAuthError, resolve_request_auth};
    let auth = match resolve_request_auth(&request) {
        Ok(auth) => auth,
        Err(RequestAuthError::AuthRequired) => {
            return native_json(
                StatusCode::UNAUTHORIZED,
                json!({"error":"unauthorized"}),
                request.headers(),
            );
        }
        Err(RequestAuthError::OrgRequired) => {
            return native_json(
                StatusCode::FORBIDDEN,
                json!({"error":"Organization required"}),
                request.headers(),
            );
        }
    };
    let id = match workspace_id(&request) {
        Ok(id) => id,
        Err(response) => return response,
    };
    let (data, headers, _) = match super::tool_calls::read_tool_call(request).await {
        Ok(call) => call,
        Err(response) => return response,
    };
    perform_call(storage, &auth, None, tool_id, &headers, id, data).await
}

pub(super) async fn execute_call(
    storage: &ProjectReads, auth: &crate::units::request_auth::RequestAuth,
    scope: Option<&super::StoredScope>, tool_id: &str, request: axum::extract::Request, data: Value,
) -> Response {
    let id = match workspace_id(&request) {
        Ok(id) => id,
        Err(response) => return response,
    };
    let (parts, _) = request.into_parts();
    perform_call(storage, auth, scope, tool_id, &parts.headers, id, data).await
}

pub(super) fn workspace_id(request: &axum::extract::Request) -> Result<String, Response> {
    let mut ids = crate::units::query_pairs(request)
        .into_iter().flatten().filter_map(|(key, value)| (key == "workspaceId").then_some(value));
    ids.next().filter(|id| !id.is_empty() && ids.next().is_none()).map(|id| id.into_owned())
        .ok_or_else(|| native_json(StatusCode::BAD_REQUEST, json!({"error":"A single workspaceId is required"}), request.headers()))
}

pub(super) async fn authorize_replay(
    storage: &ProjectReads, auth: &crate::units::request_auth::RequestAuth,
    scope: &super::StoredScope, id: &str, headers: &HeaderMap,
) -> Result<(), Response> {
    use crate::units::workspaces::registrations;
    match registrations::read_scoped(storage, auth, scope, id, |_| ()).await {
        Ok(Some(())) => Ok(()),
        Ok(None) => Err(native_json(StatusCode::NOT_FOUND, json!({"error":"Workspace not available"}), headers)),
        Err(error) => Err(registrations::unavailable(headers, error)),
    }
}

async fn perform_call(
    storage: &ProjectReads, auth: &crate::units::request_auth::RequestAuth,
    scope: Option<&super::StoredScope>, tool_id: &str, headers: &HeaderMap,
    workspace_id: String, data: Value,
) -> Response {
    use crate::units::workspaces::registrations;
    if tool_id == "search_content" && data.get("decisionPackage") == Some(&Value::Bool(true)) {
        return search::decision::execute(storage, auth, scope, headers, workspace_id, data).await;
    }
    let operation = match parse(tool_id, &data) {
        Ok(op) => op,
        Err(message) => {
            return native_json(StatusCode::BAD_REQUEST, json!({"error":message}), &headers);
        }
    };
    let operation = move |checkout: &Checkout| perform(checkout, operation);
    let result = match scope {
        Some(scope) => registrations::read_scoped(storage, auth, scope, &workspace_id, operation).await,
        None => registrations::read(storage, auth, &workspace_id, operation).await,
    };
    match result {
        Ok(Some(Ok(value))) => native_json(StatusCode::OK, value, &headers),
        Ok(Some(Err(cause))) => filesystem_failure(tool_id, cause, &data, &headers),
        Ok(None) => native_json(
            StatusCode::NOT_FOUND,
            json!({"error":"Workspace is not registered"}),
            &headers,
        ),
        Err(cause) => registrations::unavailable(&headers, cause),
    }
}

enum Operation {
    Read(Tool, Arguments),
    Search(search::Query),
}

#[derive(Clone, Copy)]
enum Tool {
    View,
    FileStat,
}

struct Arguments {
    path: String,
    offset: Option<usize>,
    limit: Option<usize>,
    show_line_numbers: bool,
    encoding: Option<Encoding>,
}

#[derive(Clone, Copy)]
enum Encoding {
    Utf8,
    Base64,
    Hex,
    Binary,
}

fn parse(tool_id: &str, data: &Value) -> Result<Operation, &'static str> {
    let tool = match tool_id {
        "find_files" | "search_content" => {
            return search::parse(tool_id, data).map(Operation::Search);
        }
        "view" => Tool::View,
        "file_stat" => Tool::FileStat,
        _ => return Err("Unknown workspace tool"),
    };
    let object = data.as_object().ok_or("Tool arguments must be an object")?;
    let path = object
        .get("path")
        .and_then(Value::as_str)
        .ok_or("path must be a string")?;
    if path.len() > MAX_ARGUMENT_BYTES {
        return Err("path is too long");
    }
    let (offset, limit, show_line_numbers, encoding) = match tool {
        Tool::FileStat => (None, None, true, None),
        Tool::View => (
            optional_positive_integer(object, "offset")?,
            optional_positive_integer(object, "limit")?,
            optional_boolean(object, "showLineNumbers")?.unwrap_or(true),
            optional_encoding(object)?,
        ),
    };
    Ok(Operation::Read(
        tool,
        Arguments {
            path: if path.is_empty() {
                ".".to_owned()
            } else {
                path.to_owned()
            },
            offset,
            limit,
            show_line_numbers,
            encoding,
        },
    ))
}

fn optional_positive_integer(
    object: &Map<String, Value>,
    field: &str,
) -> Result<Option<usize>, &'static str> {
    let Some(value) = object.get(field) else {
        return Ok(None);
    };
    let number = value
        .as_u64()
        .filter(|number| *number > 0 && *number <= MAX_LINE_NUMBER)
        .ok_or("offset and limit must be positive integers")?;
    usize::try_from(number)
        .map(Some)
        .map_err(|_| "offset and limit are out of range")
}

fn optional_boolean(
    object: &Map<String, Value>,
    field: &str,
) -> Result<Option<bool>, &'static str> {
    match object.get(field) {
        None => Ok(None),
        Some(Value::Bool(value)) => Ok(Some(*value)),
        Some(_) => Err("showLineNumbers must be a boolean"),
    }
}

fn optional_encoding(object: &Map<String, Value>) -> Result<Option<Encoding>, &'static str> {
    match object.get("encoding") {
        None => Ok(None),
        Some(Value::String(value)) => match value.as_str() {
            "utf-8" | "utf8" => Ok(Some(Encoding::Utf8)),
            "base64" => Ok(Some(Encoding::Base64)),
            "hex" => Ok(Some(Encoding::Hex)),
            "binary" => Ok(Some(Encoding::Binary)),
            _ => Err("encoding must be one of utf-8, utf8, base64, hex, or binary"),
        },
        Some(_) => Err("encoding must be a string"),
    }
}

fn perform(checkout: &Checkout, operation: Operation) -> Result<Value, FsError> {
    let (tool, arguments) = match operation {
        Operation::Search(query) => return search::run(checkout, query).map(Value::String),
        Operation::Read(tool, args) => (tool, args),
    };
    let path = checkout.resolve_path(&arguments.path)?;
    match tool {
        Tool::FileStat => stat(checkout, &path, &arguments.path),
        Tool::View => view(checkout, &path, arguments),
    }
}

fn stat(checkout: &Checkout, path: &WorkspacePath, requested: &str) -> Result<Value, FsError> {
    let metadata = checkout.stat(path)?;
    let path = display_path(path, requested);
    let modified =
        DateTime::<Utc>::from_timestamp(metadata.modified_seconds, 0).ok_or(FsError::Limit)?;
    Ok(Value::String(format!(
        "{path} Type: {} Size: {} bytes Modified: {}",
        metadata.kind.wire(),
        metadata.size,
        modified.to_rfc3339_opts(SecondsFormat::Millis, true)
    )))
}

fn view(checkout: &Checkout, path: &WorkspacePath, arguments: Arguments) -> Result<Value, FsError> {
    let bytes = checkout.read_bounded(path, MAX_READ_BYTES)?;
    let display_path = display_path(path, &arguments.path);
    let mime_type = workspace_mime_type(path);
    let media_candidate = matches!(
        mime_type,
        "image/png" | "image/jpeg" | "image/webp" | "application/pdf"
    );
    let mut mislabeled_note = None;
    let media_type = media_candidate
        .then(|| inline_media_type(path, &bytes))
        .flatten();
    if arguments.encoding.is_none()
        && ((!media_candidate && !is_text_like_mime_type(mime_type))
            || (media_candidate && media_type.is_none()))
    {
        if media_candidate && is_utf8_text(&bytes) {
            mislabeled_note = Some(format!(
                "the extension says {mime_type}, but the content is not a valid file of that type"
            ));
        } else {
            return Ok(Value::String(format!(
                "{} ({} bytes, {}) — binary file not readable as text. Pass an explicit `encoding` (e.g. `base64`) to read the raw bytes, or configure `mediaTypes` on the read_file tool to surface it as a media part.",
                display_path,
                bytes.len(),
                mime_type
            )));
        }
    }
    if arguments.encoding.is_none()
        && let Some(media_type) = media_type.filter(|kind| {
            matches!(
                *kind,
                "image/png" | "image/jpeg" | "image/webp" | "application/pdf"
            )
        })
    {
        return Ok(json!({
            "__workspaceMedia": true,
            "text": format!("{display_path} ({} bytes, {})", bytes.len(), media_type),
            "mediaType": media_type,
            "data": base64::engine::general_purpose::STANDARD.encode(&bytes),
        }));
    }
    if let Some(encoding) = arguments
        .encoding
        .filter(|encoding| !matches!(encoding, Encoding::Utf8))
    {
        return Ok(Value::String(encoded_output(
            &display_path,
            &bytes,
            encoding,
        )));
    }
    let text = String::from_utf8_lossy(&bytes);
    let (total_lines, start, end, content) =
        extract_lines(&text, arguments.offset, arguments.limit);
    let content = if arguments.show_line_numbers && start != 0 {
        numbered_lines(&content, start)
    } else {
        content
    };
    let mut header = if arguments.offset.is_some() || arguments.limit.is_some() {
        format!(
            "{display_path} (lines {start}-{end} of {total_lines}, {} bytes)",
            bytes.len()
        )
    } else {
        format!("{display_path} ({} bytes)", bytes.len())
    };
    if let Some(note) = mislabeled_note {
        header.push_str(&format!(" — {note}; showing it as text"));
    }
    Ok(Value::String(format!("{header}\n{content}")))
}

fn encoded_output(display_path: &str, bytes: &[u8], encoding: Encoding) -> String {
    let name = match encoding {
        Encoding::Base64 => "base64",
        Encoding::Hex => "hex",
        Encoding::Binary => "binary",
        Encoding::Utf8 => "utf-8",
    };
    let content = match encoding {
        Encoding::Utf8 => String::from_utf8_lossy(bytes).into_owned(),
        Encoding::Base64 => base64::engine::general_purpose::STANDARD.encode(bytes),
        Encoding::Hex => {
            let mut output = String::with_capacity(bytes.len().saturating_mul(2));
            for byte in bytes {
                let _ = write!(output, "{byte:02x}");
            }
            output
        }
        Encoding::Binary => bytes.iter().map(|byte| char::from(*byte)).collect(),
    };
    format!(
        "{} ({} bytes, {name})\n{content}",
        display_path,
        bytes.len(),
    )
}

fn extract_lines(
    text: &str,
    offset: Option<usize>,
    limit: Option<usize>,
) -> (usize, usize, usize, String) {
    let total = text
        .bytes()
        .filter(|byte| *byte == b'\n')
        .count()
        .saturating_add(1);
    let start = offset.unwrap_or(1);
    let first = start.saturating_sub(1);
    if first >= total {
        return (total, 0, 0, String::new());
    }
    let remaining = total.saturating_sub(first);
    let count = limit.unwrap_or(remaining).min(remaining);
    let end = first.saturating_add(count);
    let mut output = String::new();
    for (index, line) in text.split('\n').skip(first).take(count).enumerate() {
        if index > 0 {
            output.push('\n');
        }
        output.push_str(line);
    }
    (total, start, end, output)
}

fn is_utf8_text(bytes: &[u8]) -> bool {
    !bytes.contains(&0) && std::str::from_utf8(bytes).is_ok()
}

fn display_path(path: &WorkspacePath, requested: &str) -> String {
    if requested.is_empty() || requested == "." {
        ".".to_owned()
    } else {
        path.absolute().trim_start_matches('/').to_owned()
    }
}

fn workspace_mime_type(path: &WorkspacePath) -> &'static str {
    let extension = path
        .absolute()
        .rsplit_once('.')
        .map(|(_, extension)| extension.to_ascii_lowercase());
    match extension.as_deref() {
        Some("txt" | "ini" | "env" | "csv") => "text/plain",
        Some("html" | "htm") => "text/html",
        Some("css") => "text/css",
        Some("md" | "mdx") => "text/markdown",
        Some("yaml" | "yml") => "text/yaml",
        Some("js" | "mjs" | "jsx") => "application/javascript",
        Some("ts" | "tsx") => "application/typescript",
        Some("json") => "application/json",
        Some("xml") => "application/xml",
        Some("py") => "text/x-python",
        Some("rb") => "text/x-ruby",
        Some("go") => "text/x-go",
        Some("rs") => "text/x-rust",
        Some("java") => "text/x-java",
        Some("c" | "h") => "text/x-c",
        Some("cpp" | "hpp") => "text/x-c++",
        Some("sh" | "bash" | "zsh") => "text/x-sh",
        Some("toml") => "text/toml",
        Some("sql") => "text/x-sql",
        Some("graphql" | "gql") => "application/graphql",
        Some("vue") => "text/x-vue",
        Some("svelte") => "text/x-svelte",
        Some("scss") => "text/x-scss",
        Some("sass") => "text/x-sass",
        Some("less") => "text/x-less",
        Some("php") => "application/x-php",
        Some("swift") => "text/x-swift",
        Some("kt" | "kts") => "text/x-kotlin",
        Some("dart") => "application/dart",
        Some("lua") => "text/x-lua",
        Some("r") => "text/x-r",
        Some("tf" | "tfvars") => "text/x-terraform",
        Some("sas" | "log") => "text/plain",
        Some("jsonl") => "application/jsonl",
        Some("svg") => "image/svg+xml",
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("webp") => "image/webp",
        Some("pdf") => "application/pdf",
        Some("avif") => "image/avif",
        Some("gif") => "image/gif",
        Some("ico") => "image/x-icon",
        Some("bmp") => "image/bmp",
        Some("tif" | "tiff") => "image/tiff",
        Some("heic") => "image/heic",
        Some("heif") => "image/heif",
        Some("mp3") => "audio/mpeg",
        Some("wav") => "audio/wav",
        Some("ogg") => "audio/ogg",
        Some("flac") => "audio/flac",
        Some("m4a") => "audio/mp4",
        Some("aac") => "audio/aac",
        Some("mp4") => "video/mp4",
        Some("webm") => "video/webm",
        Some("mov") => "video/quicktime",
        Some("avi") => "video/x-msvideo",
        Some("mkv") => "video/x-matroska",
        Some("zip") => "application/zip",
        Some("tar") => "application/x-tar",
        Some("gz" | "tgz") => "application/gzip",
        Some("bz2") => "application/x-bzip2",
        Some("7z") => "application/x-7z-compressed",
        Some("rar") => "application/vnd.rar",
        Some("exe" | "dll") => "application/vnd.microsoft.portable-executable",
        Some("so") => "application/x-sharedlib",
        Some("dylib") => "application/x-sharedlib",
        Some("bin" | "dat") => "application/x-binary",
        Some("wasm") => "application/wasm",
        Some("class") => "application/java-vm",
        Some("pyc") => "application/x-python-code",
        Some("doc") => "application/msword",
        Some("docx") => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        Some("xls") => "application/vnd.ms-excel",
        Some("xlsx") => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        Some("ppt") => "application/vnd.ms-powerpoint",
        Some("pptx") => "application/vnd.openxmlformats-officedocument.presentationml.presentation",
        Some("ttf") => "font/ttf",
        Some("otf") => "font/otf",
        Some("woff") => "font/woff",
        Some("woff2") => "font/woff2",
        _ => "application/octet-stream",
    }
}

fn is_text_like_mime_type(mime_type: &str) -> bool {
    mime_type.starts_with("text/")
        || mime_type == "application/octet-stream"
        || matches!(
            mime_type,
            "application/json"
                | "application/javascript"
                | "application/typescript"
                | "application/xml"
                | "application/graphql"
                | "application/x-sh"
                | "application/x-yaml"
                | "application/yaml"
                | "application/ld+json"
                | "application/sql"
                | "application/jsonl"
                | "application/x-jsonl"
                | "application/ndjson"
                | "application/x-ndjson"
                | "application/jsonlines"
                | "application/json-lines"
                | "application/x-jsonlines"
                | "application/x-php"
                | "application/dart"
        )
        || mime_type.ends_with("+json")
        || mime_type.ends_with("+xml")
}

fn numbered_lines(content: &str, start: usize) -> String {
    let total = content
        .bytes()
        .filter(|byte| *byte == b'\n')
        .count()
        .saturating_add(1);
    let last = start.saturating_add(total.saturating_sub(1));
    let width = 6usize.max(last.to_string().len().saturating_add(1));
    let mut output = String::with_capacity(
        content
            .len()
            .saturating_add(total.saturating_mul(width + 1)),
    );
    for (index, line) in content.split('\n').enumerate() {
        if index > 0 {
            output.push('\n');
        }
        let number = start.saturating_add(index);
        let _ = write!(output, "{number:>width$}→{line}");
    }
    output
}

fn inline_media_type(path: &WorkspacePath, bytes: &[u8]) -> Option<&'static str> {
    let extension = path.absolute().rsplit_once('.')?.1.to_ascii_lowercase();
    let declared = match extension.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "pdf" => "application/pdf",
        _ => return None,
    };
    let head = &bytes[..bytes.len().min(1024)];
    let actual = if head.starts_with(&[0x89, b'P', b'N', b'G']) {
        Some("image/png")
    } else if head.starts_with(&[0xff, 0xd8, 0xff]) {
        Some("image/jpeg")
    } else if head.len() >= 12 && head.starts_with(b"RIFF") && &head[8..12] == b"WEBP" {
        Some("image/webp")
    } else if head.starts_with(b"GIF87a") || head.starts_with(b"GIF89a") {
        Some("image/gif")
    } else if pdf_signature(head) {
        Some("application/pdf")
    } else {
        None
    }?;
    match declared {
        "image/png" | "image/jpeg" | "image/webp" | "application/pdf" if declared != actual => {
            Some(actual)
        }
        _ if declared == actual => Some(actual),
        _ => None,
    }
}

fn pdf_signature(bytes: &[u8]) -> bool {
    bytes.get(..bytes.len().min(1024)).is_some_and(|head| {
        head.windows(8).any(|window| {
            window.starts_with(b"%PDF-")
                && window[5].is_ascii_digit()
                && window[6] == b'.'
                && window[7].is_ascii_digit()
        })
    })
}

fn filesystem_failure(
    tool_id: &str,
    cause: FsError,
    data: &Value,
    headers: &HeaderMap,
) -> Response {
    let requested = data.get("path").and_then(Value::as_str).unwrap_or("");
    if tool_id == "file_stat" && matches!(&cause, FsError::System(Errno::NOENT | Errno::NOTDIR)) {
        return native_json(
            StatusCode::OK,
            json!(format!("{requested}: not found")),
            headers,
        );
    }
    let (status, message) = match cause {
        FsError::Unsafe | FsError::System(Errno::LOOP | Errno::XDEV) => (
            StatusCode::BAD_REQUEST,
            "Unsafe workspace path or file type".to_owned(),
        ),
        FsError::Limit => (
            StatusCode::PAYLOAD_TOO_LARGE,
            "Workspace file exceeds the read limit".to_owned(),
        ),
        FsError::System(Errno::NOENT | Errno::NOTDIR) => (
            StatusCode::NOT_FOUND,
            format!("Path \"{requested}\" not found"),
        ),
        FsError::System(Errno::ACCESS | Errno::PERM | Errno::ROFS) => (
            StatusCode::FORBIDDEN,
            "Workspace path is not accessible".to_owned(),
        ),
        FsError::Changed
        | FsError::System(Errno::EXIST | Errno::NOTEMPTY | Errno::ISDIR | Errno::AGAIN) => (
            StatusCode::CONFLICT,
            "Workspace path conflicts with existing contents".to_owned(),
        ),
        other => {
            tracing::warn!(error = %other, "workspace tool operation failed");
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                "Workspace filesystem operation failed".to_owned(),
            )
        }
    };
    native_json(status, json!({"error": message}), headers)
}
