use axum::http::StatusCode;
use rustix::io::Errno;
use scarlett_runtime::session_runtime::workspace_fs::{
    Checkout, Entry, EntryKind, FsError, WorkspacePath,
};
use serde_json::{Value, json};

use scarlett_runtime::session_runtime::workspace_fs::inspection::Query;
const MAX_INDEX_BYTES: usize = 4 * 1024 * 1024;

pub(super) fn permitted(path: &str) -> bool {
    !path
        .split('/')
        .any(|part| matches!(part, ".scarlett-sandbox" | ".git"))
}

pub(super) fn ignored<'a>(
    checkout: &Checkout,
    paths: impl Iterator<Item = &'a str>,
) -> Result<std::collections::HashSet<String>, (StatusCode, String)> {
    let mut input = Vec::new();
    for path in paths.filter(|path| !path.is_empty()) {
        input.extend_from_slice(path.as_bytes());
        input.push(0);
    }
    if input.is_empty() {
        return Ok(Default::default());
    }
    let output = checkout
        .inspection()
        .run(Query::Ignored(&input), MAX_INDEX_BYTES)
        .map_err(filesystem_failure)?;
    if output.truncated || !matches!(output.status, Some(0 | 1)) {
        return Err(filesystem_failure(FsError::Unsafe));
    }
    let text = String::from_utf8(output.stdout).map_err(|_| filesystem_failure(FsError::Unsafe))?;
    Ok(text.split_terminator('\0').map(str::to_owned).collect())
}

pub(super) fn inspect(
    checkout: &Checkout,
    workspace: &str,
    path: Option<&str>,
) -> Result<Value, (StatusCode, String)> {
    match path {
        Some(requested) => inspect_tree(checkout, workspace, requested),
        None => inspect_files(checkout, workspace),
    }
}

fn inspect_tree(
    checkout: &Checkout,
    workspace: &str,
    requested: &str,
) -> Result<Value, (StatusCode, String)> {
    let base = tree_path(requested).map_err(filesystem_failure)?;
    let entries = checkout.list(&base, false).map_err(filesystem_failure)?;
    let absolute = base.absolute();
    let parent = absolute.trim_start_matches('/');
    let paths = entries
        .iter()
        .map(|e| join_path(parent, &e.name))
        .collect::<Vec<_>>();
    let hidden = ignored(
        checkout,
        std::iter::once(parent).chain(paths.iter().map(String::as_str)),
    )?;
    if hidden.contains(parent) || !permitted(parent) {
        return Err(filesystem_failure(FsError::Unsafe));
    }
    let mut rendered = Vec::new();
    for (entry, relative) in entries.into_iter().zip(paths) {
        if !permitted(&relative) || hidden.contains(&relative) {
            continue;
        }
        let size = if entry.kind == EntryKind::File {
            let entry_path = WorkspacePath::parse(&relative).map_err(filesystem_failure)?;
            Some(checkout.stat(&entry_path).map_err(filesystem_failure)?.size)
        } else {
            None
        };
        rendered.push(tree_entry(&entry, &relative, size));
    }
    rendered.sort_by(tree_order);
    Ok(json!({
        "workspacePath": workspace,
        "path": requested,
        "available": true,
        "entries": rendered,
    }))
}

fn inspect_files(checkout: &Checkout, workspace: &str) -> Result<Value, (StatusCode, String)> {
    let output = checkout
        .inspection()
        .run(Query::Files, MAX_INDEX_BYTES)
        .map_err(filesystem_failure)?;
    if output.status != Some(0) {
        return Err(filesystem_failure(FsError::Unsafe));
    }
    let truncated = output.truncated;
    let mut paths = Vec::new();
    for record in output.stdout.split_inclusive(|byte| *byte == 0) {
        let Some(raw) = record.strip_suffix(&[0]) else {
            break;
        };
        let Ok(name) = std::str::from_utf8(raw) else {
            continue;
        };
        if !permitted(name) || name.ends_with('/') {
            continue;
        }
        let Ok(path) = WorkspacePath::parse(name) else {
            continue;
        };
        match checkout.stat(&path) {
            Ok(stat) if stat.kind == EntryKind::File => paths.push(name),
            Ok(_)
            | Err(
                FsError::Unsafe
                | FsError::System(Errno::NOENT | Errno::LOOP | Errno::XDEV | Errno::NOTDIR),
            ) => {}
            Err(err) => return Err(filesystem_failure(err)),
        }
    }
    paths.sort_unstable();
    paths.dedup();
    Ok(json!({
        "workspacePath": workspace,
        "available": true,
        "paths": paths,
        "truncated": truncated,
    }))
}

fn tree_path(path: &str) -> Result<WorkspacePath, FsError> {
    if path.starts_with('/') {
        return Err(FsError::Unsafe);
    }
    WorkspacePath::parse(if path.is_empty() { "/" } else { path })
}

pub(super) fn project_entry(name: &str, path: &str, kind: EntryKind, size: Option<i64>) -> Value {
    match size {
        Some(size) => json!({
            "name": name,
            "path": path,
            "type": kind.wire(),
            "size": size,
        }),
        None => json!({
            "name": name,
            "path": path,
            "type": kind.wire(),
        }),
    }
}

fn tree_entry(entry: &Entry, path: &str, size: Option<i64>) -> Value {
    project_entry(&entry.name, path, entry.kind, size)
}

fn tree_order(left: &Value, right: &Value) -> std::cmp::Ordering {
    let left_type = left.get("type").and_then(Value::as_str).unwrap_or("");
    let right_type = right.get("type").and_then(Value::as_str).unwrap_or("");
    let left_name = left.get("name").and_then(Value::as_str).unwrap_or("");
    let right_name = right.get("name").and_then(Value::as_str).unwrap_or("");
    let left_rank = if left_type == "directory" { 0 } else { 1 };
    let right_rank = if right_type == "directory" { 0 } else { 1 };
    left_rank
        .cmp(&right_rank)
        .then_with(|| left_name.cmp(right_name))
}

fn join_path(parent: &str, child: &str) -> String {
    if parent.is_empty() {
        child.to_owned()
    } else {
        format!("{parent}/{child}")
    }
}

pub(super) fn filesystem_failure(error: FsError) -> (StatusCode, String) {
    match error {
        FsError::Unsafe | FsError::System(Errno::LOOP | Errno::XDEV) => (
            StatusCode::FORBIDDEN,
            "Unsafe workspace path or file type".to_owned(),
        ),
        FsError::Limit => (
            StatusCode::PAYLOAD_TOO_LARGE,
            "Workspace filesystem limit exceeded".to_owned(),
        ),
        FsError::System(Errno::NOENT | Errno::NOTDIR) => {
            (StatusCode::NOT_FOUND, "Workspace path not found".to_owned())
        }
        FsError::System(Errno::ACCESS | Errno::PERM | Errno::ROFS) => (
            StatusCode::FORBIDDEN,
            "Workspace path is not accessible".to_owned(),
        ),
        FsError::Changed
        | FsError::System(Errno::EXIST | Errno::NOTEMPTY | Errno::ISDIR | Errno::AGAIN) => (
            StatusCode::CONFLICT,
            "Workspace path changed during listing".to_owned(),
        ),
        FsError::System(_) | FsError::Io(_) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            "Unable to inspect workspace filesystem".to_owned(),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tree_paths_accept_root_and_confined_relative_paths_only() {
        assert!(matches!(tree_path("").map(|path| path.absolute()), Ok(path) if path == "/"));
        assert!(
            matches!(tree_path("src/main.rs").map(|path| path.absolute()), Ok(path) if path == "/src/main.rs")
        );
        assert!(matches!(tree_path("/etc/passwd"), Err(FsError::Unsafe)));
        assert!(matches!(tree_path("../outside"), Err(FsError::Unsafe)));
        assert!(matches!(tree_path(".git/config"), Err(FsError::Unsafe)));
    }

    #[test]
    fn tree_entries_keep_relative_paths_and_only_files_have_sizes() {
        let directory = Entry {
            name: "src".to_owned(),
            kind: EntryKind::Directory,
        };
        let file = Entry {
            name: "main.rs".to_owned(),
            kind: EntryKind::File,
        };
        assert_eq!(
            tree_entry(&directory, "src", None),
            json!({"name":"src","path":"src","type":"directory"}),
        );
        assert_eq!(
            tree_entry(&file, "src/main.rs", Some(12)),
            json!({"name":"main.rs","path":"src/main.rs","type":"file","size":12}),
        );
    }

    #[test]
    fn tree_sorting_places_directories_before_files_then_sorts_names() {
        let mut entries = vec![
            json!({"name":"z.rs","type":"file"}),
            json!({"name":"z","type":"directory"}),
            json!({"name":"a","type":"directory"}),
            json!({"name":"a.rs","type":"file"}),
        ];
        entries.sort_by(tree_order);
        assert_eq!(
            entries,
            vec![
                json!({"name":"a","type":"directory"}),
                json!({"name":"z","type":"directory"}),
                json!({"name":"a.rs","type":"file"}),
                json!({"name":"z.rs","type":"file"}),
            ],
        );
    }

    #[test]
    fn workspace_paths_are_joined_without_root_prefixes_or_empty_segments() {
        assert_eq!(join_path("", "README.md"), "README.md");
        assert_eq!(join_path("src", "main.rs"), "src/main.rs");
    }
}
