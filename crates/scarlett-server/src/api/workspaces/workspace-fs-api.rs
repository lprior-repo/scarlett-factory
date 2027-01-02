use std::fs;
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::LazyLock;
use std::sync::mpsc;
use std::time::{Duration, Instant, UNIX_EPOCH};

use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::response::Response;
use icu_collator::{Collator, CollatorBorrowed};
use icu_locale::locale;
use serde_json::{Value, json};

use super::{Original, native_json};

#[cfg(target_os = "linux")]
#[path = "workspace-session.rs"]
mod session;
#[cfg(target_os = "linux")]
pub(crate) use session::parse_numstat;

const MAX_TEXT_FILE_BYTES: u64 = 524_288;
const APPROVED_RENDERED_ROOT: &str = ".artifacts";
fn collation() -> Result<&'static CollatorBorrowed<'static>, String> {
    static COLLATOR: LazyLock<Option<CollatorBorrowed<'static>>> =
        LazyLock::new(|| Collator::try_new(locale!("en-US").into(), Default::default()).ok());
    COLLATOR
        .as_ref()
        .ok_or_else(|| "English locale collation data is unavailable".to_owned())
}

fn string_field<'a>(value: &'a Value, key: &str) -> &'a str {
    value
        .get(key)
        .and_then(Value::as_str)
        .map_or("", |text| text)
}

fn home_root() -> PathBuf {
    match std::env::var_os("HOME") {
        Some(home) => PathBuf::from(home),
        None => PathBuf::from("/"),
    }
}

fn is_within(candidate: &Path, root: &Path) -> bool {
    candidate == root || candidate.starts_with(root)
}

fn canonical_within(candidate: &Path, root: &Path) -> Result<PathBuf, String> {
    let path =
        fs::canonicalize(candidate).map_err(|_| "Path is outside the browsable root".to_owned())?;
    if is_within(&path, root) {
        Ok(path)
    } else {
        Err("Path is outside the browsable root".to_owned())
    }
}

fn resolve_fs_root() -> Result<PathBuf, String> {
    let root = home_root();
    fs::canonicalize(&root).map_err(|error| error.to_string())
}

fn query_value(request: &Request, key: &str) -> Option<String> {
    let query = request.uri().query()?;
    form_urlencoded::parse(query.as_bytes())
        .find_map(|(name, value)| (name == key).then(|| value.into_owned()))
        .filter(|value| !value.is_empty())
}

fn response_error(status: StatusCode, message: impl Into<String>, request: &Request) -> Response {
    native_json(status, json!({"error": message.into()}), request.headers())
}

fn json_response(body: Value, request: &Request) -> Response {
    native_json(StatusCode::OK, body, request.headers())
}

fn resolve_requested(root: &Path, requested: &str) -> Result<PathBuf, String> {
    let candidate = if Path::new(requested).is_absolute() {
        PathBuf::from(requested)
    } else {
        root.join(requested)
    };
    canonical_within(&candidate, root)
}
fn scandir_error(error: std::io::Error, path: &Path) -> String {
    let (code, description) = match error.raw_os_error() {
        Some(2) => ("ENOENT", "no such file or directory"),
        Some(13) => ("EACCES", "permission denied"),
        Some(20) => ("ENOTDIR", "not a directory"),
        _ => return error.to_string(),
    };
    format!("{code}: {description}, scandir '{}'", path.display())
}

fn list_directory(root: &Path, requested: Option<&str>) -> Result<Value, String> {
    let collator = collation()?;
    let target = requested
        .filter(|path| !path.trim().is_empty())
        .and_then(|path| resolve_requested(root, path).ok())
        .filter(|path| fs::metadata(path).is_ok_and(|metadata| metadata.is_dir()));
    let target = target.as_deref().map_or(root, |path| path);
    let mut entries = fs::read_dir(target)
        .map_err(|error| scandir_error(error, target))?
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let name = entry.file_name();
            let name_text = name.to_str()?.to_owned();
            if name_text.starts_with('.') {
                return None;
            }
            let is_directory = if entry.file_type().ok()?.is_symlink() {
                resolve_requested(root, entry.path().to_str()?)
                    .ok()
                    .and_then(|real| fs::metadata(real).ok())
                    .is_some_and(|metadata| metadata.is_dir())
            } else {
                entry.file_type().ok()?.is_dir()
            };
            is_directory
                .then(|| json!({"name": name_text, "path": target.join(&name).to_string_lossy()}))
        })
        .collect::<Vec<_>>();
    entries.sort_by(|left, right| {
        collator.compare(string_field(left, "name"), string_field(right, "name"))
    });
    let parent = if target == root {
        None
    } else {
        target
            .parent()
            .map(|path| path.to_string_lossy().into_owned())
    };
    Ok(
        json!({"root": root.to_string_lossy(), "path": target.to_string_lossy(), "parent": parent, "entries": entries}),
    )
}

fn modified_at(metadata: &fs::Metadata) -> String {
    let modified = match metadata.modified() {
        Ok(time) => time,
        Err(_) => UNIX_EPOCH,
    };
    chrono::DateTime::<chrono::Utc>::from(modified)
        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

fn assert_relative(path: &str, label: &str) -> Result<String, String> {
    if path.trim().is_empty() {
        return Err(format!("Missing required query param: {label}"));
    }
    let candidate = Path::new(path);
    if candidate.is_absolute() {
        return Err(format!("{label} must be relative"));
    }
    if path.split(['/', '\\']).any(|segment| segment == "..") {
        return Err(format!("{label} escapes workspace"));
    }
    let normalized = candidate
        .components()
        .filter_map(|component| match component {
            Component::Normal(segment) => Some(segment.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("/");
    if normalized.is_empty() {
        Err(format!("{label} escapes workspace"))
    } else {
        Ok(normalized)
    }
}

fn rendered_entries(root: &Path) -> Result<Vec<Value>, String> {
    let collator = collation()?;
    let mut pending = vec![root.to_path_buf()];
    let mut entries = Vec::new();
    while let Some(directory) = pending.pop() {
        let children =
            fs::read_dir(&directory).map_err(|error| scandir_error(error, &directory))?;
        for child in children {
            let entry = child.map_err(|error| error.to_string())?;
            let metadata = fs::symlink_metadata(entry.path()).map_err(|error| error.to_string())?;
            let file_type = metadata.file_type();
            let kind = if file_type.is_dir() {
                "directory"
            } else if file_type.is_file() {
                "file"
            } else {
                continue;
            };
            let relative = entry
                .path()
                .strip_prefix(root)
                .map_err(|error| error.to_string())?
                .to_string_lossy()
                .replace(std::path::MAIN_SEPARATOR, "/");
            let name = entry.file_name().to_string_lossy().into_owned();
            entries.push(json!({"name": name, "path": relative, "type": kind, "size": metadata.len(), "updatedAt": modified_at(&metadata)}));
            if file_type.is_dir() {
                pending.push(entry.path());
            }
        }
    }
    entries.sort_by(|left, right| {
        collator.compare(string_field(left, "path"), string_field(right, "path"))
    });
    Ok(entries)
}

fn confined_workspace(root: &Path, workspace: &str) -> Result<PathBuf, String> {
    resolve_requested(root, workspace)
}

fn rendered_root(root: &Path, workspace: &str, requested_root: &str) -> Result<Value, String> {
    let safe_root = assert_relative(requested_root, "root")?;
    if safe_root != APPROVED_RENDERED_ROOT {
        return Err("Root is not approved for rendered workspace access".to_owned());
    }
    let workspace = confined_workspace(root, workspace)?;
    let rendered_path = workspace.join(&safe_root);
    let resolved = canonical_within(&rendered_path, &workspace).ok();
    let entries = match &resolved {
        Some(path) if path.is_dir() => rendered_entries(path)?,
        _ => Vec::new(),
    };
    let root_path = resolved.unwrap_or(rendered_path);
    Ok(
        json!({"workspacePath": workspace.to_string_lossy(), "root": safe_root, "rootPath": root_path.to_string_lossy(), "entries": entries}),
    )
}

fn list_artifacts(root: &Path, workspace: &str) -> Result<Value, String> {
    let listing = rendered_root(root, workspace, APPROVED_RENDERED_ROOT)?;
    Ok(
        json!({"rootPath": listing["workspacePath"], "artifactsPath": listing["rootPath"], "entries": listing["entries"]}),
    )
}

fn read_workspace_file(
    root: &Path,
    workspace: &str,
    requested: &str,
) -> Result<Value, (StatusCode, String)> {
    let safe =
        assert_relative(requested, "path").map_err(|message| (StatusCode::FORBIDDEN, message))?;
    if safe.split('/').next() != Some(APPROVED_RENDERED_ROOT) {
        return Err((
            StatusCode::FORBIDDEN,
            "Root is not approved for rendered workspace access".to_owned(),
        ));
    }
    let workspace =
        confined_workspace(root, workspace).map_err(|message| (StatusCode::FORBIDDEN, message))?;
    let path = canonical_within(&workspace.join(&safe), &workspace).map_err(|_| {
        (
            StatusCode::FORBIDDEN,
            "Path is outside the workspace".to_owned(),
        )
    })?;
    let metadata = fs::symlink_metadata(&path)
        .map_err(|error| (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?;
    if metadata.is_dir() {
        return Err((StatusCode::BAD_REQUEST, "Path is a directory".to_owned()));
    }
    if !metadata.is_file() {
        return Err((
            StatusCode::INTERNAL_SERVER_ERROR,
            "Unsupported file type".to_owned(),
        ));
    }
    let file = fs::File::open(&path)
        .map_err(|error| (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?;
    let mut prefix = Vec::new();
    file.take(MAX_TEXT_FILE_BYTES)
        .read_to_end(&mut prefix)
        .map_err(|error| (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?;
    let truncated = metadata.len() > MAX_TEXT_FILE_BYTES;
    let name = Path::new(requested)
        .file_name()
        .map_or_else(String::new, |value| value.to_string_lossy().into_owned());
    let base = json!({"workspacePath": workspace.to_string_lossy(), "path": safe, "name": name, "size": metadata.len(), "updatedAt": modified_at(&metadata)});
    match std::str::from_utf8(&prefix) {
        Ok(content) => Ok(
            json!({"workspacePath": base["workspacePath"], "path": base["path"], "name": base["name"], "size": base["size"], "updatedAt": base["updatedAt"], "contentType": "text", "content": content, "truncated": truncated}),
        ),
        Err(_) => Ok(
            json!({"workspacePath": base["workspacePath"], "path": base["path"], "name": base["name"], "size": base["size"], "updatedAt": base["updatedAt"], "contentType": "unsupported"}),
        ),
    }
}

const GIT_TIMEOUT: Duration = Duration::from_secs(10);

fn git(cwd: &Path, args: &[&str]) -> Option<String> {
    let mut command = Command::new("git");
    command.args(args).current_dir(cwd);
    let output = bounded_output(command, GIT_TIMEOUT)?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

/// Runs `command` to completion. When it outlives `timeout` the child is
/// killed and reaped and `None` is returned, like any other failed run.
fn bounded_output(mut command: Command, timeout: Duration) -> Option<Output> {
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = command.spawn().ok()?;
    let deadline = Instant::now() + timeout;
    let stdout = child.stdout.take().map(drain_pipe);
    let stderr = child.stderr.take().map(drain_pipe);
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(5)),
            Ok(None) | Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    };
    Some(Output {
        status,
        stdout: collect_pipe(stdout, deadline)?,
        stderr: collect_pipe(stderr, deadline)?,
    })
}

fn drain_pipe(mut pipe: impl Read + Send + 'static) -> mpsc::Receiver<Vec<u8>> {
    let (sender, receiver) = mpsc::channel();
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        if pipe.read_to_end(&mut bytes).is_ok() {
            let _ = sender.send(bytes);
        }
    });
    receiver
}

/// A pipe still open after the deadline belongs to a process that outlived
/// the command, so the run fails instead of waiting for it.
fn collect_pipe(receiver: Option<mpsc::Receiver<Vec<u8>>>, deadline: Instant) -> Option<Vec<u8>> {
    let Some(receiver) = receiver else {
        return Some(Vec::new());
    };
    let remaining = deadline
        .saturating_duration_since(Instant::now())
        .max(Duration::from_millis(100));
    receiver.recv_timeout(remaining).ok()
}

#[cfg(test)]
mod git_timeout_tests {
    use super::bounded_output;
    use std::process::Command;
    use std::time::{Duration, Instant};

    #[test]
    fn command_that_never_finishes_is_abandoned_at_the_deadline() {
        let mut command = Command::new("sleep");
        command.arg("60");
        let started = Instant::now();
        assert!(bounded_output(command, Duration::from_millis(200)).is_none());
        assert!(started.elapsed() < Duration::from_secs(10));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn expired_child_is_killed_and_reaped() -> Result<(), std::io::Error> {
        let dir = tempfile::tempdir()?;
        let pid_file = dir.path().join("pid");
        let mut command = Command::new("sh");
        command
            .args(["-c", "echo $$ > \"$0\"; exec sleep 60"])
            .arg(&pid_file);
        assert!(bounded_output(command, Duration::from_secs(2)).is_none());
        let pid = std::fs::read_to_string(&pid_file)?;
        // A child that was killed but not reaped would remain here as a zombie.
        let entry = std::path::Path::new("/proc").join(pid.trim());
        assert!(
            !pid.trim().is_empty() && !entry.exists(),
            "{entry:?} remains"
        );
        Ok(())
    }

    #[test]
    fn command_within_the_deadline_returns_its_output() {
        let mut command = Command::new("sh");
        command.args(["-c", "printf ok"]);
        let output = bounded_output(command, Duration::from_secs(10));
        assert_eq!(output.map(|output| output.stdout), Some(b"ok".to_vec()));
    }
}

fn slug(value: &str) -> String {
    let normalized = value
        .to_ascii_lowercase()
        .chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() {
                character
            } else {
                '-'
            }
        })
        .collect::<String>();
    normalized
        .split('-')
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("-")
}

fn short_hash(value: &str) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(value.as_bytes())
        .iter()
        .take(6)
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn normalize_git_url(url: &str) -> String {
    let url = url.strip_suffix(".git").map_or(url, |value| value);
    let url = if let Some((host, path)) = url
        .strip_prefix("git@")
        .and_then(|value| value.split_once(':'))
    {
        format!("https://{host}/{path}")
    } else if let Some(value) = url.strip_prefix("ssh://git@") {
        format!("https://{value}")
    } else {
        url.to_owned()
    };
    url.to_ascii_lowercase()
}

fn string_override(path: &Path) -> Option<String> {
    fs::read_to_string(path)
        .ok()
        .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
        .and_then(|value| value["resourceId"].as_str().map(str::to_owned))
        .filter(|value| !value.is_empty())
}

fn codebase(root: &Path, path: &str) -> Result<Value, (StatusCode, String)> {
    let path = resolve_requested(root, path).map_err(|message| (StatusCode::FORBIDDEN, message))?;
    let absolute = path.to_string_lossy().into_owned();
    let git_dir = git(&path, &["rev-parse", "--git-dir"]);
    let git_url = git_dir
        .as_ref()
        .and_then(|_| git(&path, &["remote", "get-url", "origin"]))
        .or_else(|| {
            git_dir
                .as_ref()
                .and_then(|_| git(&path, &["remote"]))
                .and_then(|remotes| remotes.lines().next().map(str::to_owned))
                .and_then(|remote| git(&path, &["remote", "get-url", &remote]))
        });
    let root_path = match git_dir
        .as_ref()
        .and_then(|_| git(&path, &["rev-parse", "--show-toplevel"]))
    {
        Some(path) => path,
        None => absolute,
    };
    let common_dir = git_dir
        .as_ref()
        .and_then(|_| git(&path, &["rev-parse", "--git-common-dir"]));
    let main_repo = common_dir
        .filter(|common| common != ".git" && Some(common.as_str()) != git_dir.as_deref())
        .and_then(|common| {
            Path::new(&root_path)
                .join(common)
                .parent()
                .map(Path::to_path_buf)
        });
    let normalized_url = git_url.as_deref().map(normalize_git_url);
    let name = match git_url.as_ref().and_then(|url| url.rsplit('/').next()) {
        Some(value) => value
            .strip_suffix(".git")
            .map_or(value, |suffix| suffix)
            .to_owned(),
        None => Path::new(&root_path)
            .file_name()
            .map_or_else(String::new, |value| value.to_string_lossy().into_owned()),
    };
    let id_source = match normalized_url {
        Some(url) => url,
        None => match main_repo {
            Some(repo) => repo.to_string_lossy().into_owned(),
            None => root_path.clone(),
        },
    };
    let default_id = format!("{}-{}", slug(&name), short_hash(&id_source));
    let config_path = Path::new(&root_path).join(".scarlettcode/database.json");
    let global_config = home_root().join(".scarlettcode/database.json");
    let resource_id = crate::launch_environment::var("SCARLETT_RESOURCE_ID")
        .filter(|value| !value.is_empty())
        .or_else(|| string_override(&config_path))
        .or_else(|| string_override(&global_config))
        .or_else(|| crate::launch_environment::var("SCARLETT_LEGACY_RESOURCE_ID"))
        .filter(|value| !value.is_empty())
        .map_or(default_id, |value| value);
    let git_branch = git_dir
        .as_ref()
        .and_then(|_| git(&path, &["rev-parse", "--abbrev-ref", "HEAD"]));
    let mut result = json!({"resourceId": resource_id, "name": name, "rootPath": root_path});
    if let Some(value) = git_url {
        result["gitUrl"] = json!(value);
    }
    if let Some(value) = git_branch {
        result["gitBranch"] = json!(value);
    }
    Ok(result)
}

fn is_session_id(value: &str) -> bool {
    let bytes = value.as_bytes();
    bytes.len() == 36
        && bytes.iter().enumerate().all(|(index, byte)| match index {
            8 | 13 | 18 | 23 => *byte == b'-',
            14 => (b'1'..=b'8').contains(byte),
            19 => matches!(*byte, b'8'..=b'b'),
            _ => byte.is_ascii_digit() || (b'a'..=b'f').contains(byte),
        })
}

pub(super) async fn handle(State(_original): State<Original>, mut request: Request) -> Response {
    if !super::request_gate::local_request(&request) {
        return native_json(
            StatusCode::UNAUTHORIZED,
            json!({"error":"unauthorized"}),
            request.headers(),
        );
    }
    #[cfg(target_os = "linux")]
    if request.uri().path().starts_with("/web/workspace/")
        && let Some(workspace) = query_value(&request, "workspacePath")
        && let Some(storage) = request.extensions_mut().remove::<super::ProjectReads>()
    {
        let entry = storage.sessions.session_workspace(&workspace);
        if entry.is_some() || is_session_id(&workspace) {
            return session::handle(&storage, entry, workspace, request).await;
        }
    }
    let root = match resolve_fs_root() {
        Ok(root) => root,
        Err(error) => return response_error(StatusCode::INTERNAL_SERVER_ERROR, error, &request),
    };
    let route = request.uri().path();
    let workspace = query_value(&request, "workspacePath");
    let path = query_value(&request, "path");
    let result = match route {
        "/web/fs/list" => {
            return match list_directory(&root, path.as_deref()) {
                Ok(body) => json_response(body, &request),
                Err(error) => response_error(StatusCode::INTERNAL_SERVER_ERROR, error, &request),
            };
        }
        "/web/artifacts/list" => {
            let Some(workspace) = path else {
                return response_error(
                    StatusCode::BAD_REQUEST,
                    "Missing required query param: path",
                    &request,
                );
            };
            list_artifacts(&root, &workspace).map_err(|message| {
                (
                    if message == "Path is outside the browsable root" {
                        StatusCode::FORBIDDEN
                    } else {
                        StatusCode::INTERNAL_SERVER_ERROR
                    },
                    message,
                )
            })
        }
        "/web/workspace/rendered/list" => {
            let Some(workspace) = workspace else {
                return response_error(
                    StatusCode::BAD_REQUEST,
                    "Missing required query param: workspacePath",
                    &request,
                );
            };
            let Some(rendered) = query_value(&request, "root") else {
                return response_error(
                    StatusCode::BAD_REQUEST,
                    "Missing required query param: root",
                    &request,
                );
            };
            rendered_root(&root, &workspace, &rendered).map_err(|message| {
                (
                    if message.contains("outside")
                        || message.contains("relative")
                        || message.contains("escapes")
                        || message.contains("approved")
                        || message.contains("available")
                    {
                        StatusCode::FORBIDDEN
                    } else {
                        StatusCode::INTERNAL_SERVER_ERROR
                    },
                    message,
                )
            })
        }
        "/web/workspace/file" => {
            let Some(workspace) = workspace else {
                return response_error(
                    StatusCode::BAD_REQUEST,
                    "Missing required query param: workspacePath",
                    &request,
                );
            };
            let Some(path) = path else {
                return response_error(
                    StatusCode::BAD_REQUEST,
                    "Missing required query param: path",
                    &request,
                );
            };
            return match read_workspace_file(&root, &workspace, &path) {
                Ok(body) => json_response(body, &request),
                Err((status, message)) => response_error(status, message, &request),
            };
        }
        "/web/codebase/resolve" => {
            let Some(path) = path else {
                return response_error(
                    StatusCode::BAD_REQUEST,
                    "Missing required query param: path",
                    &request,
                );
            };
            // Git may take its whole timeout, so it must not hold an async worker.
            tokio::task::spawn_blocking(move || codebase(&root, &path))
                .await
                .unwrap_or_else(|_| {
                    Err((
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "Codebase lookup failed".to_owned(),
                    ))
                })
        }
        "/web/workspace/changes" => {
            let Some(workspace) = workspace else {
                return response_error(
                    StatusCode::BAD_REQUEST,
                    "Missing required query param: workspacePath",
                    &request,
                );
            };
            Ok(json!({"workspacePath":workspace, "available":false, "changes":[]}))
        }
        "/web/workspace/changes/patches" => {
            let Some(workspace) = workspace else {
                return response_error(
                    StatusCode::BAD_REQUEST,
                    "Missing required query param: workspacePath",
                    &request,
                );
            };
            let scope_value = query_value(&request, "scope");
            let scope = scope_value
                .as_deref()
                .map_or("branch", std::convert::identity);
            if scope != "branch" && scope != "uncommitted" {
                return response_error(
                    StatusCode::BAD_REQUEST,
                    "scope must be branch or uncommitted",
                    &request,
                );
            }
            Ok(json!({
                "workspacePath":workspace,
                "available":false,
                "changes":[],
                "scope":scope,
                "patches":{},
                "omittedPatches":{}
            }))
        }
        "/web/workspace/tree" | "/web/workspace/files" => {
            let Some(_) = workspace else {
                return response_error(
                    StatusCode::BAD_REQUEST,
                    "Missing required query param: workspacePath",
                    &request,
                );
            };
            return response_error(
                StatusCode::FORBIDDEN,
                "Session workspace is not available",
                &request,
            );
        }
        _ => return response_error(StatusCode::NOT_FOUND, "Route not found", &request),
    };
    match result {
        Ok(body) => json_response(body, &request),
        Err((status, message)) => response_error(status, message, &request),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::Router;
    use axum::body::{Body, to_bytes};
    use axum::http::{Method, header};
    use axum::routing::any;
    use std::os::unix::fs::symlink;
    use tempfile::TempDir;
    use tower::ServiceExt;

    const RESOURCE_TEST_CHILD: &str = "SCARLETT_WORKSPACE_RESOURCE_TEST_CHILD";

    fn run_resource_test_child(
        test_name: &str,
        scarlett_resource_id: Option<&str>,
        older_resource_id: Option<&str>,
    ) -> Result<(), Box<dyn std::error::Error>> {
        let test = format!("units::workspace_fs_api::tests::{test_name}");
        let home = tempfile::tempdir()?;
        let mut command = Command::new(std::env::current_exe()?);
        command
            .args(["--exact", &test, "--nocapture"])
            .env_clear()
            .env("PATH", std::env::var_os("PATH").ok_or("missing PATH")?)
            .env("HOME", home.path())
            .env("SCARLETT_SKIP_DOTENV", "true")
            .env(RESOURCE_TEST_CHILD, test_name);
        if let Some(value) = scarlett_resource_id {
            command.env("SCARLETT_RESOURCE_ID", value);
        }
        if let Some(value) = older_resource_id {
            command.env("SCARLETT_LEGACY_RESOURCE_ID", value);
        }
        let output = command.output()?;
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success() && stdout.contains("1 passed"),
            "{stdout}\n{stderr}"
        );
        Ok(())
    }

    fn workspace_with_resource_id(
        root: &Path,
        workspace: &str,
        resource_id: &str,
    ) -> Result<(), Box<dyn std::error::Error>> {
        let config = root.join(workspace).join(".scarlettcode/database.json");
        fs::create_dir_all(
            config
                .parent()
                .ok_or("workspace config has no parent directory")?,
        )?;
        fs::write(&config, json!({"resourceId":resource_id}).to_string())?;
        Ok(())
    }

    #[test]
    fn rendered_root_does_not_reveal_a_link_target_outside_the_workspace()
    -> Result<(), Box<dyn std::error::Error>> {
        let temp = TempDir::new()?;
        let root = fs::canonicalize(temp.path())?;
        let outside = root.join("outside");
        let workspace = root.join("project");
        fs::create_dir(&outside)?;
        fs::write(outside.join("secret"), "x")?;
        let rendered = workspace.join(APPROVED_RENDERED_ROOT);
        fs::create_dir_all(rendered.parent().ok_or("rendered root has no parent")?)?;
        symlink(&outside, &rendered)?;
        let listing = rendered_root(&root, "project", APPROVED_RENDERED_ROOT)?;
        assert_eq!(listing["rootPath"], json!(rendered));
        assert_eq!(listing["entries"], json!([]));
        Ok(())
    }

    #[test]
    fn codebase_prefers_native_resource_id_over_older_and_workspace_setting()
    -> Result<(), Box<dyn std::error::Error>> {
        const TEST_NAME: &str =
            "codebase_prefers_native_resource_id_over_older_and_workspace_setting";
        if std::env::var(RESOURCE_TEST_CHILD).as_deref() != Ok(TEST_NAME) {
            return run_resource_test_child(
                TEST_NAME,
                Some("native-resource"),
                Some("legacy-resource"),
            );
        }

        let temp = TempDir::new()?;
        workspace_with_resource_id(temp.path(), "project", "project-resource")?;
        let result = codebase(temp.path(), "project")
            .map_err(|(_, message)| std::io::Error::other(message))?;
        assert_eq!(result["resourceId"], json!("native-resource"));
        Ok(())
    }

    #[test]
    fn codebase_keeps_resource_ids_isolated_between_workspace_configs()
    -> Result<(), Box<dyn std::error::Error>> {
        const TEST_NAME: &str = "codebase_keeps_resource_ids_isolated_between_workspace_configs";
        if std::env::var(RESOURCE_TEST_CHILD).as_deref() != Ok(TEST_NAME) {
            return run_resource_test_child(TEST_NAME, None, Some("legacy-resource"));
        }

        let temp = TempDir::new()?;
        workspace_with_resource_id(temp.path(), "first", "first-project-resource")?;
        workspace_with_resource_id(temp.path(), "second", "second-project-resource")?;
        let first = codebase(temp.path(), "first")
            .map_err(|(_, message)| std::io::Error::other(message))?;
        let second = codebase(temp.path(), "second")
            .map_err(|(_, message)| std::io::Error::other(message))?;
        assert_eq!(first["resourceId"], json!("first-project-resource"));
        assert_eq!(second["resourceId"], json!("second-project-resource"));
        Ok(())
    }

    #[test]
    fn confinement_rejects_traversal_absolute_nul_and_symlink_escape()
    -> Result<(), Box<dyn std::error::Error>> {
        let temp = std::env::temp_dir().join(format!("workspace-fs-test-{}", std::process::id()));
        let root = temp.join("root");
        let outside = temp.join("outside");
        fs::create_dir_all(&root)?;
        fs::create_dir_all(&outside)?;
        fs::write(outside.join("secret"), "secret")?;
        symlink(&outside, root.join("escape"))?;
        let real_root = fs::canonicalize(&root)?;
        assert!(assert_relative("../secret", "path").is_err());
        assert!(assert_relative("/etc/passwd", "path").is_err());
        assert!(canonical_within(&real_root.join("bad\0path"), &real_root).is_err());
        assert!(assert_relative("..\\secret", "path").is_err());
        assert!(canonical_within(&root.join("escape/secret"), &real_root).is_err());
        let request = Request::builder()
            .extension(crate::connection_metadata::loopback())
            .uri("/?path=%2e%2e%2Fsecret")
            .body(axum::body::Body::empty())?;
        let encoded_path = query_value(&request, "path").ok_or("missing parsed query value")?;
        assert!(assert_relative(&encoded_path, "path").is_err());
        fs::remove_dir_all(temp)?;
        Ok(())
    }

    const REPORT_TEXT: &str = "fixture report line one\nfixture report line two\n";
    const UNAPPROVED_ROOT: &str = ".secrets";
    const UNAPPROVED_ROOT_ERROR: &str = "Root is not approved for rendered workspace access";

    struct ArtifactFixture {
        workspace: PathBuf,
        _temp: TempDir,
    }

    fn artifact_fixture() -> Result<ArtifactFixture, Box<dyn std::error::Error>> {
        let root = resolve_fs_root()?;
        let temp = tempfile::Builder::new()
            .prefix(".scarlett-fs-artifact-")
            .tempdir_in(&root)?;
        let artifacts = temp.path().join(APPROVED_RENDERED_ROOT);
        fs::create_dir_all(&artifacts)?;
        fs::write(artifacts.join("report.txt"), REPORT_TEXT)?;
        Ok(ArtifactFixture {
            workspace: temp.path().to_path_buf(),
            _temp: temp,
        })
    }

    fn mounted_fs_router() -> Router {
        Router::<Original>::new()
            .route("/web/workspace/rendered/list", any(super::handle))
            .route("/web/artifacts/list", any(super::handle))
            .route("/web/workspace/file", any(super::handle))
            .with_state(Original::Disabled)
    }

    async fn get_mounted(
        router: &Router,
        route: &str,
        query: &[(&str, &str)],
    ) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
        let mut encoded = String::new();
        {
            let mut pairs = form_urlencoded::Serializer::new(&mut encoded);
            for (key, value) in query {
                pairs.append_pair(key, value);
            }
        }
        let request = axum::http::Request::builder()
            .extension(crate::connection_metadata::loopback())
            .method(Method::GET)
            .uri(format!("{route}?{encoded}"))
            .header("origin", "http://localhost")
            .header(header::HOST, "localhost")
            .body(Body::empty())?;
        let response = router.clone().oneshot(request).await?;
        let status = response.status();
        let bytes = to_bytes(response.into_body(), 262_144).await?;
        let body: Value = serde_json::from_slice(&bytes)?;
        Ok((status, body))
    }

    fn canonical_workspace(
        fixture: &ArtifactFixture,
    ) -> Result<String, Box<dyn std::error::Error>> {
        Ok(fs::canonicalize(&fixture.workspace)?
            .to_string_lossy()
            .into_owned())
    }

    fn canonical_artifacts_path(
        fixture: &ArtifactFixture,
    ) -> Result<String, Box<dyn std::error::Error>> {
        Ok(
            fs::canonicalize(fixture.workspace.join(APPROVED_RENDERED_ROOT))?
                .to_string_lossy()
                .into_owned(),
        )
    }

    #[tokio::test]
    async fn rendered_list_mounted_shows_exact_artifact_file()
    -> Result<(), Box<dyn std::error::Error>> {
        // Given
        let fixture = artifact_fixture()?;
        let router = mounted_fs_router();
        let workspace = canonical_workspace(&fixture)?;
        let expected_root_path = canonical_artifacts_path(&fixture)?;

        // When
        let (status, body) = get_mounted(
            &router,
            "/web/workspace/rendered/list",
            &[
                ("workspacePath", &workspace),
                ("root", APPROVED_RENDERED_ROOT),
            ],
        )
        .await?;

        // Then
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["root"], json!(APPROVED_RENDERED_ROOT));
        assert_eq!(body["workspacePath"], json!(workspace));
        assert_eq!(body["rootPath"], json!(expected_root_path));
        let entries = body["entries"]
            .as_array()
            .ok_or("rendered entries missing")?;
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0]["name"], json!("report.txt"));
        assert_eq!(entries[0]["path"], json!("report.txt"));
        assert_eq!(entries[0]["type"], json!("file"));
        assert_eq!(entries[0]["size"], json!(REPORT_TEXT.len() as u64));
        Ok(())
    }

    #[tokio::test]
    async fn artifacts_list_mounted_shows_exact_artifact_file()
    -> Result<(), Box<dyn std::error::Error>> {
        // Given
        let fixture = artifact_fixture()?;
        let router = mounted_fs_router();
        let workspace = canonical_workspace(&fixture)?;
        let expected_artifacts_path = canonical_artifacts_path(&fixture)?;

        // When
        let (status, body) =
            get_mounted(&router, "/web/artifacts/list", &[("path", &workspace)]).await?;

        // Then
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["rootPath"], json!(workspace));
        assert_eq!(body["artifactsPath"], json!(expected_artifacts_path));
        let entries = body["entries"]
            .as_array()
            .ok_or("artifact entries missing")?;
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0]["name"], json!("report.txt"));
        assert_eq!(entries[0]["type"], json!("file"));
        assert_eq!(entries[0]["size"], json!(REPORT_TEXT.len() as u64));
        Ok(())
    }

    #[tokio::test]
    async fn file_endpoint_mounted_returns_exact_text_untruncated()
    -> Result<(), Box<dyn std::error::Error>> {
        // Given
        let fixture = artifact_fixture()?;
        let router = mounted_fs_router();
        let workspace = canonical_workspace(&fixture)?;
        let report_path = format!("{APPROVED_RENDERED_ROOT}/report.txt");

        // When
        let (status, body) = get_mounted(
            &router,
            "/web/workspace/file",
            &[("workspacePath", &workspace), ("path", &report_path)],
        )
        .await?;

        // Then
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["workspacePath"], json!(workspace));
        assert_eq!(body["path"], json!(report_path));
        assert_eq!(body["name"], json!("report.txt"));
        assert_eq!(body["size"], json!(REPORT_TEXT.len() as u64));
        assert_eq!(body["contentType"], json!("text"));
        assert_eq!(body["content"], json!(REPORT_TEXT));
        assert_eq!(body["truncated"], json!(false));
        Ok(())
    }

    #[tokio::test]
    async fn nested_file_is_listed_and_read_through_mounted_routes()
    -> Result<(), Box<dyn std::error::Error>> {
        let fixture = artifact_fixture()?;
        let router = mounted_fs_router();
        let workspace = canonical_workspace(&fixture)?;
        let nested_dir = fixture
            .workspace
            .join(APPROVED_RENDERED_ROOT)
            .join("nested");
        fs::create_dir(&nested_dir)?;
        let nested_text = "Nested workspace note.\n";
        fs::write(nested_dir.join("note.txt"), nested_text)?;
        let nested_path = format!("{APPROVED_RENDERED_ROOT}/nested/note.txt");

        let (list_status, listing) = get_mounted(
            &router,
            "/web/workspace/rendered/list",
            &[
                ("workspacePath", &workspace),
                ("root", APPROVED_RENDERED_ROOT),
            ],
        )
        .await?;

        assert_eq!(list_status, StatusCode::OK);
        let entries = listing["entries"]
            .as_array()
            .ok_or("rendered entries missing")?;
        let nested_entry = entries
            .iter()
            .find(|entry| entry["path"] == json!("nested/note.txt"))
            .ok_or("nested file missing from rendered listing")?;
        assert_eq!(nested_entry["name"], json!("note.txt"));
        assert_eq!(nested_entry["type"], json!("file"));
        assert_eq!(nested_entry["size"], json!(nested_text.len() as u64));

        let (read_status, file) = get_mounted(
            &router,
            "/web/workspace/file",
            &[("workspacePath", &workspace), ("path", &nested_path)],
        )
        .await?;

        assert_eq!(read_status, StatusCode::OK);
        assert_eq!(file["workspacePath"], json!(workspace));
        assert_eq!(file["path"], json!(nested_path));
        assert_eq!(file["name"], json!("note.txt"));
        assert_eq!(file["size"], json!(nested_text.len() as u64));
        assert_eq!(file["contentType"], json!("text"));
        assert_eq!(file["content"], json!(nested_text));
        assert_eq!(file["truncated"], json!(false));
        Ok(())
    }

    #[tokio::test]
    async fn rendered_list_mounted_refuses_unapproved_root_without_inspecting_files()
    -> Result<(), Box<dyn std::error::Error>> {
        // Given: an approved artifact plus a populated unapproved root, so a
        // refusal can only originate from root approval, never from file reads.
        let fixture = artifact_fixture()?;
        let unapproved = fixture.workspace.join(UNAPPROVED_ROOT);
        fs::create_dir_all(&unapproved)?;
        fs::write(unapproved.join("report.txt"), "UNAPPROVED-SECRET-CONTENT")?;
        let router = mounted_fs_router();
        let workspace = canonical_workspace(&fixture)?;

        // When
        let (status, body) = get_mounted(
            &router,
            "/web/workspace/rendered/list",
            &[("workspacePath", &workspace), ("root", UNAPPROVED_ROOT)],
        )
        .await?;

        // Then
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert_eq!(body, json!({"error": UNAPPROVED_ROOT_ERROR}));

        // When: traversal into the unapproved root is rejected before resolution.
        let (status, body) = get_mounted(
            &router,
            "/web/workspace/rendered/list",
            &[
                ("workspacePath", &workspace),
                ("root", ".artifacts/../.secrets"),
            ],
        )
        .await?;

        // Then
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert_eq!(body, json!({"error": "root escapes workspace"}));
        Ok(())
    }

    #[tokio::test]
    async fn file_endpoint_mounted_refuses_unapproved_root_and_outside_workspace()
    -> Result<(), Box<dyn std::error::Error>> {
        // Given: the same file exists under both the approved and unapproved roots.
        let fixture = artifact_fixture()?;
        let unapproved = fixture.workspace.join(UNAPPROVED_ROOT);
        fs::create_dir_all(&unapproved)?;
        fs::write(unapproved.join("report.txt"), "UNAPPROVED-SECRET-CONTENT")?;
        let router = mounted_fs_router();
        let workspace = canonical_workspace(&fixture)?;

        // When: the file endpoint is asked for a readable file under an unapproved root.
        let (status, body) = get_mounted(
            &router,
            "/web/workspace/file",
            &[
                ("workspacePath", &workspace),
                ("path", &format!("{UNAPPROVED_ROOT}/report.txt")),
            ],
        )
        .await?;

        // Then: refusal happens before any content is read.
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert_eq!(body, json!({"error": UNAPPROVED_ROOT_ERROR}));

        // When: the workspace itself lies outside the browsable root.
        let (status, body) = get_mounted(
            &router,
            "/web/workspace/file",
            &[
                ("workspacePath", "/usr/share"),
                ("path", &format!("{APPROVED_RENDERED_ROOT}/report.txt")),
            ],
        )
        .await?;

        // Then
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert_eq!(body, json!({"error": "Path is outside the browsable root"}));
        Ok(())
    }
}
