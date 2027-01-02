use std::collections::{BTreeMap, HashMap};

use scarlett_runtime::session_runtime::workspace_fs::{Checkout, FsError};
use scarlett_runtime::session_runtime::workspace_fs::{
    WorkspacePath,
    inspection::{Inspection, Query},
};
use serde_json::{Map, Value, json};

const MAX_STATUS_BYTES: usize = 1024 * 1024;
const MAX_DIFF_BYTES: usize = 512 * 1024;
const MAX_PATCH_SET_BYTES: usize = 8 * 1024 * 1024;
const MAX_CHANGES: usize = 8192;

#[derive(Clone, Debug, PartialEq, Eq)]
struct Change {
    path: String,
    previous_path: Option<String>,
    status: &'static str,
    additions: Option<u64>,
    deletions: Option<u64>,
    binary: bool,
}

fn git_status(code: &[u8]) -> &'static str {
    if code == b"??" {
        "untracked"
    } else if code.contains(&b'U') || matches!(code, b"AA" | b"DD") {
        "conflicted"
    } else if code.contains(&b'R') {
        "renamed"
    } else if code.contains(&b'C') {
        "copied"
    } else if code.contains(&b'D') {
        "deleted"
    } else if code.contains(&b'A') {
        "added"
    } else {
        "modified"
    }
}

fn parse_status(output: &[u8]) -> Option<BTreeMap<String, Change>> {
    let records = output.split(|byte| *byte == 0).collect::<Vec<_>>();
    let mut result = BTreeMap::new();
    let mut index = 0;
    while index < records.len() {
        let record = records[index];
        index += 1;
        if record.is_empty() {
            continue;
        }
        if record.len() < 4 || record[2] != b' ' {
            return None;
        }
        let code = &record[..2];
        let status = git_status(code);
        let path = std::str::from_utf8(&record[3..]).ok()?.to_owned();
        let rename = status == "renamed" || status == "copied";
        let previous_path = if rename {
            let previous = std::str::from_utf8(records.get(index)?).ok()?.to_owned();
            index += 1;
            Some(previous)
        } else {
            None
        };
        result.insert(
            path.clone(),
            Change {
                path,
                previous_path,
                status,
                additions: None,
                deletions: None,
                binary: false,
            },
        );
        if result.len() > MAX_CHANGES {
            return None;
        }
    }
    Some(result)
}

fn parse_name_status(output: &[u8]) -> Option<Vec<Change>> {
    let records = output.split(|byte| *byte == 0).collect::<Vec<_>>();
    let mut result = Vec::new();
    let mut index = 0;
    while index < records.len() {
        let record = records[index];
        index += 1;
        if record.is_empty() {
            continue;
        }
        let status = git_status(record);
        let rename = status == "renamed" || status == "copied";
        let first = std::str::from_utf8(records.get(index)?).ok()?.to_owned();
        index += 1;
        let (path, previous_path) = if rename {
            let second = std::str::from_utf8(records.get(index)?).ok()?.to_owned();
            index += 1;
            (second, Some(first))
        } else {
            (first, None)
        };
        result.push(Change {
            path,
            previous_path,
            status,
            additions: None,
            deletions: None,
            binary: false,
        });
        if result.len() > MAX_CHANGES {
            return None;
        }
    }
    Some(result)
}

pub(crate) fn parse_numstat(output: &[u8]) -> HashMap<String, (Option<u64>, Option<u64>, bool)> {
    let records = output.split(|byte| *byte == 0).collect::<Vec<_>>();
    let mut stats = HashMap::new();
    let mut index = 0;
    while index < records.len() {
        let record = records[index];
        index += 1;
        if record.is_empty() {
            continue;
        }
        let Some(first_tab) = record.iter().position(|byte| *byte == b'\t') else {
            continue;
        };
        let Some(offset) = record[first_tab + 1..]
            .iter()
            .position(|byte| *byte == b'\t')
        else {
            continue;
        };
        let second_tab = first_tab + 1 + offset;
        let additions = &record[..first_tab];
        let deletions = &record[first_tab + 1..second_tab];
        let path = if second_tab + 1 == record.len() {
            let Some(old) = records.get(index) else {
                continue;
            };
            let Some(new) = records.get(index + 1) else {
                continue;
            };
            index += 2;
            let _ = old;
            let Ok(path) = std::str::from_utf8(new) else {
                continue;
            };
            path
        } else {
            let Ok(path) = std::str::from_utf8(&record[second_tab + 1..]) else {
                continue;
            };
            path
        };
        if additions == b"-" || deletions == b"-" {
            stats.insert(path.to_owned(), (None, None, true));
        } else if let (Ok(additions), Ok(deletions)) = (
            std::str::from_utf8(additions)
                .ok()
                .and_then(|text| text.parse::<u64>().ok())
                .ok_or(()),
            std::str::from_utf8(deletions)
                .ok()
                .and_then(|text| text.parse::<u64>().ok())
                .ok_or(()),
        ) {
            stats.insert(path.to_owned(), (Some(additions), Some(deletions), false));
        }
    }
    stats
}

fn safe_branch(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 200
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'/' | b'.' | b'_' | b'-'))
        && !value.starts_with('-')
        && !value.contains("..")
        && !value.ends_with('/')
        && !value.ends_with('.')
}

fn comparison_base(
    git: &Inspection<'_>,
    scope: Option<&str>,
    base_branch: &str,
) -> Result<String, FsError> {
    let local = scope == Some("uncommitted");
    if !local && !safe_branch(base_branch) {
        return Err(FsError::Changed);
    }
    let output = git.run(
        if local {
            Query::Head
        } else {
            Query::Base(base_branch)
        },
        128,
    )?;
    if output.truncated || output.status != Some(0) {
        return Err(FsError::Changed);
    }
    let value = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    if matches!(value.len(), 40 | 64) && value.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        Ok(value)
    } else {
        Err(FsError::Changed)
    }
}

fn quote_path(value: &str) -> String {
    let mut output = String::new();
    let mut quote = false;
    for character in value.chars() {
        let escaped = match character {
            '"' => Some("\\\"".to_owned()),
            '\\' => Some("\\\\".to_owned()),
            '\x07' => Some("\\a".to_owned()),
            '\x08' => Some("\\b".to_owned()),
            '\t' => Some("\\t".to_owned()),
            '\n' => Some("\\n".to_owned()),
            '\x0b' => Some("\\v".to_owned()),
            '\x0c' => Some("\\f".to_owned()),
            '\r' => Some("\\r".to_owned()),
            value if value.is_control() => Some(format!("\\{:03o}", u32::from(value))),
            _ => None,
        };
        quote |= escaped.is_some();
        if let Some(escaped) = escaped {
            output.push_str(&escaped);
        } else {
            output.push(character);
        }
    }
    if quote {
        format!("\"{output}\"")
    } else {
        output
    }
}

fn diff_header(change: &Change) -> String {
    let old = change.previous_path.as_deref().unwrap_or(&change.path);
    format!(
        "diff --git {} {}",
        quote_path(&format!("a/{old}")),
        quote_path(&format!("b/{}", change.path))
    )
}

fn new_file_patch(change: &Change, bytes: &[u8]) -> String {
    let mut patch = format!("{}\nnew file mode 100644\n", diff_header(change));
    let destination = quote_path(&format!("b/{}", change.path));
    if change.binary {
        patch.push_str(&format!(
            "Binary files /dev/null and {destination} differ\n"
        ));
    } else if !bytes.is_empty() {
        let count = change.additions.unwrap_or_default();
        let range = if count == 1 {
            "1".to_owned()
        } else {
            format!("1,{count}")
        };
        patch.push_str(&format!(
            "--- /dev/null\n+++ {destination}\n@@ -0,0 +{range} @@\n"
        ));
        let text = String::from_utf8_lossy(bytes);
        for line in text.split_inclusive('\n') {
            patch.push('+');
            patch.push_str(line);
        }
        if !text.ends_with('\n') {
            patch.push_str("\n\\ No newline at end of file\n");
        }
    }
    patch
}

fn sections(output: &[u8]) -> Vec<&[u8]> {
    let mut starts = output
        .windows(b"diff --git ".len())
        .enumerate()
        .filter_map(|(index, bytes)| {
            (bytes == b"diff --git " && (index == 0 || output.get(index - 1) == Some(&b'\n')))
                .then_some(index)
        })
        .collect::<Vec<_>>();
    if starts.first().copied() != Some(0) {
        starts.insert(0, 0);
    }
    starts
        .iter()
        .enumerate()
        .filter_map(|(index, start)| {
            let end = starts.get(index + 1).copied().unwrap_or(output.len());
            let slice = output.get(*start..end)?;
            slice.starts_with(b"diff --git ").then_some(slice)
        })
        .collect()
}

fn error(status: axum::http::StatusCode, message: &str) -> (axum::http::StatusCode, String) {
    (status, message.to_owned())
}

pub(super) fn unavailable(workspace: &str, scope: Option<&str>) -> Value {
    let mut value = json!({"workspacePath":workspace,"available":false,"changes":[]});
    if scope.is_some() {
        value["scope"] = json!(scope.unwrap_or("branch"));
        value["patches"] = json!({});
        value["omittedPatches"] = json!({});
    }
    value
}

fn parse_failed() -> (axum::http::StatusCode, String) {
    error(
        axum::http::StatusCode::PAYLOAD_TOO_LARGE,
        "Workspace change output exceeds limits or is not valid UTF-8",
    )
}

pub(super) fn inspect(
    checkout: &Checkout,
    workspace: &str,
    scope: Option<&str>,
    base_branch: &str,
) -> Result<Value, (axum::http::StatusCode, String)> {
    let git = checkout.inspection();
    let patch_mode = scope.is_some();
    let response_scope = scope.unwrap_or("branch");
    let head = comparison_base(&git, Some("uncommitted"), base_branch)
        .map_err(|_| error(axum::http::StatusCode::CONFLICT, "HEAD unavailable"))?;
    let base = if scope == Some("uncommitted") {
        head.clone()
    } else {
        comparison_base(&git, scope, base_branch).map_err(|_| {
            error(
                axum::http::StatusCode::CONFLICT,
                "Comparison base unavailable. Fetch the base branch or request scope=uncommitted",
            )
        })?
    };
    let status_output = git.run(Query::Status, MAX_STATUS_BYTES).map_err(|_| {
        error(
            axum::http::StatusCode::SERVICE_UNAVAILABLE,
            "Session workspace is not available",
        )
    })?;
    if status_output.status != Some(0) || status_output.truncated {
        return Ok(unavailable(workspace, scope));
    }
    let mut changes = match parse_status(&status_output.stdout) {
        Some(changes) => changes,
        None => return Err(parse_failed()),
    };
    let base_arg = base.as_str();
    let tracked_output = git
        .run(Query::Changed(base_arg), MAX_STATUS_BYTES)
        .map_err(|_| {
            error(
                axum::http::StatusCode::SERVICE_UNAVAILABLE,
                "Session workspace is not available",
            )
        })?;
    if tracked_output.truncated {
        return Err(parse_failed());
    }
    let tracked = if tracked_output.status == Some(0) {
        parse_name_status(&tracked_output.stdout).ok_or_else(parse_failed)?
    } else {
        return Err(error(
            axum::http::StatusCode::SERVICE_UNAVAILABLE,
            "Git change listing failed",
        ));
    };
    changes.retain(|_, c| matches!(c.status, "untracked" | "conflicted"));
    for change in tracked {
        let should_replace = changes
            .get(&change.path)
            .is_none_or(|existing| !matches!(existing.status, "untracked" | "conflicted"));
        if should_replace {
            changes.insert(change.path.clone(), change);
        }
    }
    if changes.len() > MAX_CHANGES {
        return Err(parse_failed());
    }
    let stats_output = git
        .run(Query::Stats(base_arg), MAX_STATUS_BYTES)
        .map_err(|_| {
            error(
                axum::http::StatusCode::SERVICE_UNAVAILABLE,
                "Session workspace is not available",
            )
        })?;
    if stats_output.truncated {
        return Err(parse_failed());
    }
    if stats_output.status != Some(0) {
        return Err(error(
            axum::http::StatusCode::SERVICE_UNAVAILABLE,
            "Git statistics failed",
        ));
    }
    {
        let stats = parse_numstat(&stats_output.stdout);
        for change in changes.values_mut() {
            if let Some((additions, deletions, binary)) = stats.get(&change.path) {
                change.additions = *additions;
                change.deletions = *deletions;
                change.binary = *binary;
            }
        }
    }
    let mut new_files = Map::new();
    let mut omitted = Map::new();
    let mut spent = 0usize;
    let mut read_bytes = 0usize;
    changes.retain(|name, _| super::tree::permitted(name));
    for change in changes.values_mut().filter(|c| c.status == "untracked") {
        let path = WorkspacePath::parse(&change.path).map_err(super::tree::filesystem_failure)?;
        if read_bytes >= MAX_PATCH_SET_BYTES {
            omitted.insert(change.path.clone(), json!("total-too-large"));
            continue;
        }
        let bytes = match checkout.read_bounded(&path, MAX_DIFF_BYTES) {
            Ok(bytes) => bytes,
            Err(FsError::Limit) => {
                omitted.insert(change.path.clone(), json!("file-too-large"));
                continue;
            }
            Err(
                FsError::Unsafe
                | FsError::System(
                    rustix::io::Errno::LOOP | rustix::io::Errno::XDEV | rustix::io::Errno::NOENT,
                ),
            ) => continue,
            Err(e) => return Err(super::tree::filesystem_failure(e)),
        };
        read_bytes += bytes.len();
        change.binary = bytes.iter().take(8000).any(|byte| *byte == 0);
        if !change.binary {
            change.additions = Some(bytes.split_inclusive(|b| *b == b'\n').count() as u64);
            change.deletions = Some(0);
        }
        if !patch_mode {
            continue;
        }
        let patch = new_file_patch(change, &bytes);
        if patch.len() > MAX_DIFF_BYTES {
            omitted.insert(change.path.clone(), json!("file-too-large"));
        } else if spent + patch.len() > MAX_PATCH_SET_BYTES {
            omitted.insert(change.path.clone(), json!("total-too-large"));
        } else {
            spent += patch.len();
            new_files.insert(change.path.clone(), Value::String(patch));
        }
    }
    let (wire_changes, additions, deletions) = changes.values().try_fold(
        (Vec::with_capacity(changes.len()), 0u64, 0u64),
        |(mut projected, additions, deletions), change| {
            let additions = change
                .additions
                .map_or(Some(additions), |value| additions.checked_add(value))
                .ok_or_else(|| {
                    error(
                        axum::http::StatusCode::PAYLOAD_TOO_LARGE,
                        "Workspace change totals exceed limits",
                    )
                })?;
            let deletions = change
                .deletions
                .map_or(Some(deletions), |value| deletions.checked_add(value))
                .ok_or_else(|| {
                    error(
                        axum::http::StatusCode::PAYLOAD_TOO_LARGE,
                        "Workspace change totals exceed limits",
                    )
                })?;
            let mut item = json!({"path":change.path,"status":change.status});
            if let Some(path) = &change.previous_path {
                item["previousPath"] = json!(path);
            }
            if let Some(additions) = change.additions {
                item["additions"] = json!(additions);
            }
            if let Some(deletions) = change.deletions {
                item["deletions"] = json!(deletions);
            }
            if change.binary {
                item["binary"] = json!(true);
            }
            projected.push(item);
            Ok((projected, additions, deletions))
        },
    )?;
    let mut response = json!({"workspacePath":workspace,"available":true,"changes":wire_changes,"additions":additions,"deletions":deletions});
    response["comparisonHead"] = json!(head);
    response["comparisonBase"] = json!(base_arg);
    if !patch_mode {
        return Ok(response);
    }
    response["scope"] = json!(response_scope);
    let patch_output = git
        .run(Query::Patches(base_arg), MAX_PATCH_SET_BYTES)
        .map_err(|_| {
            error(
                axum::http::StatusCode::SERVICE_UNAVAILABLE,
                "Session workspace is not available",
            )
        })?;
    if patch_output.status != Some(0) {
        response["patches"] = json!({});
        response["omittedPatches"] = json!({});
        response["diffError"] = json!(format!(
            "git diff exited with code {}",
            patch_output.status.unwrap_or(-1)
        ));
        return Ok(response);
    }
    let total_too_large = patch_output.truncated || patch_output.stdout.len() > MAX_PATCH_SET_BYTES;
    let mut output_sections = sections(&patch_output.stdout);
    if total_too_large {
        output_sections.pop();
    }
    let by_header = output_sections
        .into_iter()
        .filter_map(|section| {
            let line_end = section.iter().position(|byte| *byte == b'\n')?;
            let header = std::str::from_utf8(&section[..line_end]).ok()?.to_owned();
            Some((header, section))
        })
        .collect::<HashMap<_, _>>();
    let mut patches = new_files;
    for change in changes.values() {
        if change.status == "untracked" {
            continue;
        }
        let header = diff_header(change);
        if let Some(section) = by_header.get(&header) {
            if section.len() > MAX_DIFF_BYTES {
                omitted.insert(change.path.clone(), json!("file-too-large"));
            } else if spent
                .checked_add(section.len())
                .is_some_and(|total| total <= MAX_PATCH_SET_BYTES)
            {
                let value = String::from_utf8_lossy(section).into_owned();
                spent += section.len();
                patches.insert(change.path.clone(), json!(value));
            } else {
                omitted.insert(change.path.clone(), json!("total-too-large"));
            }
        } else if total_too_large {
            omitted.insert(change.path.clone(), json!("total-too-large"));
        } else {
            omitted.insert(change.path.clone(), json!("diff-missing"));
        }
    }
    response["patches"] = Value::Object(patches);
    response["omittedPatches"] = Value::Object(omitted);
    Ok(response)
}
