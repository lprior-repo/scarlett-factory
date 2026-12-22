use axum::http::StatusCode;
use chrono::{DateTime, SecondsFormat, Utc};
use rustix::io::Errno;
use scarlett_runtime::session_runtime::workspace_fs::{
    Checkout, EntryKind, FsError, WorkspacePath,
};
use serde_json::{Value, json};

use super::super::APPROVED_RENDERED_ROOT;
use super::tree::filesystem_failure as map_fs_error;
const MAX_TEXT_FILE_BYTES: usize = super::super::MAX_TEXT_FILE_BYTES as usize;

fn relative_path(path: &str, label: &str) -> Result<String, (StatusCode, String)> {
    if path.trim().is_empty() {
        return Err((
            StatusCode::BAD_REQUEST,
            format!("Missing required query param: {label}"),
        ));
    }
    if path.starts_with('/') {
        return Err((StatusCode::FORBIDDEN, format!("{label} must be relative")));
    }
    if path.split(['/', '\\']).any(|part| part == "..") {
        return Err((StatusCode::FORBIDDEN, format!("{label} escapes workspace")));
    }
    let normalized = path
        .split('/')
        .filter(|part| !matches!(*part, "" | "."))
        .collect::<Vec<_>>()
        .join("/");
    if normalized.is_empty() {
        return Err((StatusCode::FORBIDDEN, format!("{label} escapes workspace")));
    }
    Ok(normalized)
}

fn approved_root(root: &str) -> Result<(), (StatusCode, String)> {
    let safe = relative_path(root, "root")?;
    if safe != APPROVED_RENDERED_ROOT {
        return Err((
            StatusCode::FORBIDDEN,
            "Root is not approved for rendered workspace access".to_owned(),
        ));
    }
    Ok(())
}

fn workspace_path(checkout: &Checkout, path: &str) -> Result<WorkspacePath, (StatusCode, String)> {
    checkout.resolve_path(path).map_err(map_fs_error)
}

fn timestamp(seconds: i64) -> Result<String, (StatusCode, String)> {
    DateTime::<Utc>::from_timestamp(seconds, 0)
        .map(|value| value.to_rfc3339_opts(SecondsFormat::Millis, true))
        .ok_or_else(|| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                "Invalid workspace timestamp".to_owned(),
            )
        })
}

pub(super) fn file(
    checkout: &Checkout,
    workspace: &str,
    path: &str,
) -> Result<Value, (StatusCode, String)> {
    let safe = relative_path(path, "path")?;
    if !super::tree::permitted(&safe)
        || (!safe.starts_with(".artifacts/")
            && super::tree::ignored(checkout, std::iter::once(safe.as_str()))?.contains(&safe))
    {
        return Err(map_fs_error(FsError::Unsafe));
    }
    let resolved = workspace_path(checkout, &safe)?;
    let stat = checkout.stat(&resolved).map_err(map_fs_error)?;
    if stat.kind == EntryKind::Directory {
        return Err((StatusCode::BAD_REQUEST, "Path is a directory".to_owned()));
    }
    let size = u64::try_from(stat.size).map_err(|_| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            "Invalid workspace file size".to_owned(),
        )
    })?;
    let bytes = checkout
        .read_prefix(&resolved, MAX_TEXT_FILE_BYTES)
        .map_err(map_fs_error)?;
    let truncated = size > MAX_TEXT_FILE_BYTES as u64;
    let shown = &bytes[..bytes.len().min(MAX_TEXT_FILE_BYTES)];
    let name = safe.rsplit('/').next().unwrap_or(&safe);
    let updated_at = timestamp(stat.modified_seconds)?;
    let mut result = json!({"workspacePath":workspace,"path":safe,"name":name,"size":size,"updatedAt":updated_at});
    if let Ok(content) = std::str::from_utf8(shown) {
        result["contentType"] = json!("text");
        result["content"] = json!(content);
        result["truncated"] = json!(truncated);
    } else {
        result["contentType"] = json!("unsupported");
    }
    Ok(result)
}

pub(super) fn rendered(
    checkout: &Checkout,
    workspace: &str,
    root: &str,
) -> Result<Value, (StatusCode, String)> {
    approved_root(root)?;
    let resolved_root = workspace_path(checkout, APPROVED_RENDERED_ROOT)?;
    let root_stat = match checkout.stat(&resolved_root) {
        Ok(stat) => stat,
        Err(FsError::System(Errno::NOENT)) => {
            return Ok(json!({
                "workspacePath": workspace,
                "root": APPROVED_RENDERED_ROOT,
                "rootPath": format!("/{APPROVED_RENDERED_ROOT}"),
                "entries": []
            }));
        }
        Err(error) => return Err(map_fs_error(error)),
    };
    let mut entries = Vec::new();
    if root_stat.kind == EntryKind::Directory {
        for entry in checkout.list(&resolved_root, true).map_err(map_fs_error)? {
            let child_path = format!("{APPROVED_RENDERED_ROOT}/{}", entry.name);
            let resolved_child = workspace_path(checkout, &child_path)?;
            let stat = checkout.stat(&resolved_child).map_err(map_fs_error)?;
            let name = entry
                .name
                .rsplit('/')
                .next()
                .unwrap_or(&entry.name)
                .to_owned();
            let size = if entry.kind == EntryKind::Directory {
                0
            } else {
                stat.size
            };
            let mut rendered =
                super::tree::project_entry(&name, &entry.name, entry.kind, Some(size));
            rendered["updatedAt"] = json!(timestamp(stat.modified_seconds)?);
            entries.push(rendered);
        }
    }
    entries.sort_by(|left, right| {
        left.get("path")
            .and_then(Value::as_str)
            .cmp(&right.get("path").and_then(Value::as_str))
    });
    Ok(json!({
        "workspacePath": workspace,
        "root": APPROVED_RENDERED_ROOT,
        "rootPath": format!("/{APPROVED_RENDERED_ROOT}"),
        "entries": entries
    }))
}
