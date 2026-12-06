//! Native, root-confined filesystem reads for Factory's local filesystem routes.
//!
//! Session-backed workspace operations remain delegated to the shipped Factory
//! implementation, which authorizes sessions through its store and reads the
//! live sandbox controller. It shells out to Git for NUL-delimited status and
//! name/status and numstat queries, uses `merge-base` against `origin/<base>`
//! (falling back to `HEAD`), and uses a throwaway index/object directory for
//! untracked patches; the native HTTP process has no session sandbox executor.
//! The shared request gate reproduces loopback auth and CORS; controller/session
//! operations remain delegated to the shipped implementation.

use std::fs;
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::sync::LazyLock;
use std::time::UNIX_EPOCH;

use axum::extract::{Request, State};
use axum::http::{Method, StatusCode};
use axum::response::Response;
use icu_collator::{Collator, CollatorBorrowed};
use icu_locale::locale;
use serde_json::{Value, json};

use super::{Original, native_json, original};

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

fn resolve_requested(root: &Path, requested: &str) -> Option<PathBuf> {
    let candidate = if Path::new(requested).is_absolute() {
        PathBuf::from(requested)
    } else {
        root.join(requested)
    };
    canonical_within(&candidate, root).ok()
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
        .and_then(|path| resolve_requested(root, path))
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
    let candidate = if Path::new(workspace).is_absolute() {
        PathBuf::from(workspace)
    } else {
        root.join(workspace)
    };
    canonical_within(&candidate, root)
}

fn rendered_root(root: &Path, workspace: &str, requested_root: &str) -> Result<Value, String> {
    let safe_root = assert_relative(requested_root, "root")?;
    if safe_root != APPROVED_RENDERED_ROOT {
        return Err("Root is not approved for rendered workspace access".to_owned());
    }
    let workspace = confined_workspace(root, workspace)?;
    let rendered_path = workspace.join(&safe_root);
    let entries = match canonical_within(&rendered_path, &workspace) {
        Ok(path) if fs::metadata(&path).is_ok_and(|metadata| metadata.is_dir()) => {
            rendered_entries(&path)?
        }
        Ok(_) | Err(_) => Vec::new(),
    };
    let root_path = match fs::canonicalize(&rendered_path) {
        Ok(path) => path,
        Err(_) => rendered_path,
    };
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

fn git(cwd: &Path, args: &[&str]) -> Option<String> {
    let output = Command::new("git")
        .args(args)
        .current_dir(cwd)
        .output()
        .ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).trim().to_owned())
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
    let requested = if Path::new(path).is_absolute() {
        PathBuf::from(path)
    } else {
        root.join(path)
    };
    let path =
        canonical_within(&requested, root).map_err(|message| (StatusCode::FORBIDDEN, message))?;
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
    let config_path = Path::new(&root_path).join(".mastracode/database.json");
    let global_config = home_root().join(".mastracode/database.json");
    let resource_id = std::env::var("MASTRA_RESOURCE_ID")
        .ok()
        .filter(|value| !value.is_empty())
        .or_else(|| string_override(&config_path))
        .or_else(|| string_override(&global_config))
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

pub(super) async fn handle(State(original_state): State<Original>, request: Request) -> Response {
    // The filesystem routes authenticate through LocalFactoryAuth; match its
    // loopback Host + Origin check, rather than falling through to a 501
    // (local-auth.js:19-27,37-47).
    if !super::factory_request_gate::local_request(&request) {
        return match original_state {
            Original::Disabled => native_json(
                StatusCode::UNAUTHORIZED,
                json!({"error":"unauthorized"}),
                request.headers(),
            ),
            original @ Original::Comparison(_) => original::proxy(State(original), request).await,
        };
    }
    // These routes are GET-only (fs.js:1131-1290); native-only misses are
    // stopped by the route registry, while comparison runs defer to Hono.
    if request.method() != Method::GET {
        return original::proxy(State(original_state), request).await;
    }
    let session_path =
        query_value(&request, "workspacePath").is_some_and(|workspace| is_session_id(&workspace));
    if session_path
        && matches!(
            request.uri().path(),
            "/web/workspace/rendered/list"
                | "/web/workspace/file"
                | "/web/workspace/changes"
                | "/web/workspace/changes/patches"
                | "/web/workspace/tree"
                | "/web/workspace/files"
        )
    {
        // These routes inspect the authorized session sandbox; the native
        // server has no sandbox executor (fs.js:275-312, 332-374, 498-547,
        // 677-746, 968-1090).
        return original::proxy(State(original_state), request).await;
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
            codebase(&root, &path)
        }
        "/web/workspace/changes" => {
            let Some(workspace) = workspace else {
                return response_error(
                    StatusCode::BAD_REQUEST,
                    "Missing required query param: workspacePath",
                    &request,
                );
            };
            // The shipped route returns this empty projection for non-session
            // workspaces (fs.js:1185-1199).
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
            // The non-session fallback adds empty patch maps (fs.js:1201-1216).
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
            // Without a resolved session, neither route can inspect a sandbox (fs.js:1219-1249).
            return response_error(
                StatusCode::FORBIDDEN,
                "Session workspace is not available",
                &request,
            );
        }
        _ => return original::proxy(State(original_state), request).await,
    };
    match result {
        Ok(body) => json_response(body, &request),
        Err((status, message)) => response_error(status, message, &request),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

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
            .uri("/?path=%2e%2e%2Fsecret")
            .body(axum::body::Body::empty())?;
        let encoded_path = query_value(&request, "path").ok_or("missing parsed query value")?;
        assert!(assert_relative(&encoded_path, "path").is_err());
        fs::remove_dir_all(temp)?;
        Ok(())
    }
}
